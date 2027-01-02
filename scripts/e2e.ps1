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
# Version 2 rejects an uninitialised variable. Two spellings of one name
# still alias; scripts/lint-ps-vars rejects that.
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
$script:ClipTrace = @()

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
  function Assert-Plan([int]$Dpi, [bool]$Aware, [int]$BaseW, [int]$BaseH, [int]$ExpW, [int]$ExpH, [int]$AddW, [int]$AddH, [string]$Label) {
    $plan = Get-ResizePlan $BaseW $BaseH $Dpi $Aware
    if ($plan.ExpectedW -ne $ExpW -or $plan.ExpectedH -ne $ExpH -or $plan.WindowAddW -ne $AddW -or $plan.WindowAddH -ne $AddH) {
      Write-Result 'FAIL' 'self-test' "$Label produced window +$($plan.WindowAddW)x$($plan.WindowAddH) and view $($plan.ExpectedW)x$($plan.ExpectedH)"
      exit 1
    }
  }
  # Blade at 200%: unaware +80 logical became 3040x1928. The plan must ask for
  # 80 physical pixels, which is +40 logical when the thread stays unaware.
  Assert-Plan 192 $true 2880 1800 2960 1864 80 64 '200% per-monitor'
  Assert-Plan 192 $false 2880 1800 2960 1864 40 32 '200% unaware'
  Assert-Plan 96 $true 1920 1080 2000 1144 80 64 '100% per-monitor'
  Assert-Plan 96 $false 1920 1080 2000 1144 80 64 '100% unaware'
  Assert-Plan 120 $false 1000 800 1080 864 64 51 '125% unaware'
  Assert-Plan 144 $false 2880 1800 2960 1864 53 43 '150% unaware'

  $mem = New-Object System.IO.MemoryStream
  $bomWriter = New-Object System.IO.StreamWriter($mem, [Text.Encoding]::UTF8)
  $bomWriter.Flush()
  $preamble = $mem.ToArray()
  if ($preamble.Length -lt 3 -or $preamble[0] -ne 0xEF -or $preamble[1] -ne 0xBB -or $preamble[2] -ne 0xBF) {
    Write-Result 'FAIL' 'self-test' 'UTF-8 StreamWriter did not show the BOM Windows PowerShell writes'
    exit 1
  }
  $clean = New-Object System.IO.MemoryStream
  $noBom = New-Object System.Text.UTF8Encoding $false
  $safeWriter = New-Object System.IO.StreamWriter($clean, $noBom)
  $safeWriter.Flush()
  if ($clean.Length -ne 0) {
    Write-Result 'FAIL' 'self-test' 'a no-BOM writer still wrote a preamble'
    exit 1
  }
  $payload = ConvertTo-RemoteScript "#!/bin/bash`n"
  Write-RawByte $clean $payload
  $sent = $clean.ToArray()
  if ($sent.Length -lt 2 -or $sent[0] -ne 0x23 -or $sent[1] -ne 0x21) {
    Write-Result 'FAIL' 'self-test' 'stdin bytes do not start with the shebang'
    exit 1
  }

  # Last offer wins. Publishing the client file before the host item has
  # arrived is the race that revoked the client offer with serving=0.
  $expect = @{
    'clipboard-text'      = @('clip-set-text', 'recv-text', 'offer-text', 'clip-get-text')
    'clipboard-text-crlf' = @('clip-set-text-b64', 'recv-utf16', 'offer-utf16', 'clip-get-text')
    'clipboard-png-alpha' = @('clip-set-png', 'recv-dibv5', 'offer-dibv5', 'clip-check-png')
    'clipboard-html'      = @('clip-set-html-b64', 'recv-html', 'offer-html', 'clip-get-html')
    'clipboard-binary'    = @('clip-set-octet', 'recv-octet', 'offer-octet', 'clip-get-octet')
    'clipboard-files'     = @('offer-tree', 'recv-files', 'offer-files', 'hash-uris')
  }
  $seen = @{}
  foreach ($phase in (Get-ClipPhase)) {
    $want = $expect[$phase.Name]
    if ($null -eq $want) {
      Write-Result 'FAIL' 'self-test' "unexpected clipboard phase $($phase.Name)"
      exit 1
    }
    $seen[$phase.Name] = $true
    $got = @($phase.HostSet, $phase.HostArrived, $phase.ClientOffer, $phase.ClientArrived)
    if (($got -join ',') -ne ($want -join ',')) {
      Write-Result 'FAIL' 'self-test' "$($phase.Name) order is $($got -join ',')"
      exit 1
    }
    if (Test-HostBeforeClient $phase.Name @($phase.ClientOffer, $phase.HostSet, $phase.HostArrived)) {
      Write-Result 'FAIL' 'self-test' "$($phase.Name) accepted a client offer that came first"
      exit 1
    }
    if (Test-HostBeforeClient $phase.Name @($phase.HostSet, $phase.ClientOffer)) {
      Write-Result 'FAIL' 'self-test' "$($phase.Name) accepted a client offer before the host item arrived"
      exit 1
    }
    if (-not (Test-HostBeforeClient $phase.Name @($phase.HostSet, $phase.HostArrived, $phase.ClientOffer))) {
      Write-Result 'FAIL' 'self-test' "$($phase.Name) rejected host, then arrival, then the client offer"
      exit 1
    }
    $script:ClipTrace = @()
    if (Test-PublishAllowed $phase.Name) {
      Write-Result 'FAIL' 'self-test' "$($phase.Name) allowed a client offer before the host item arrived"
      exit 1
    }
    $script:ClipTrace = @($phase.HostSet, $phase.HostArrived)
    if (-not (Test-PublishAllowed $phase.Name)) {
      Write-Result 'FAIL' 'self-test' "$($phase.Name) refused a client offer after the host item arrived"
      exit 1
    }
  }
  foreach ($name in $expect.Keys) {
    if (-not $seen.ContainsKey($name)) {
      Write-Result 'FAIL' 'self-test' "clipboard phase $name is missing"
      exit 1
    }
  }
  $orderDir = Join-Path ([IO.Path]::GetTempPath()) ('gliff-e2e-order-' + [guid]::NewGuid().ToString('n'))
  New-Item -ItemType Directory -Force -Path $orderDir | Out-Null
  try {
    $script:ClipTrace = @('clip-set-text', 'recv-text')
    $offerPath = Join-Path $orderDir 'offer-text'
    Publish-ClientOffer 'clipboard-text' { [IO.File]::WriteAllText($offerPath, 'mark') }.GetNewClosure()
    if (-not (Test-Path -LiteralPath $offerPath)) {
      Write-Result 'FAIL' 'self-test' 'a sequenced client offer was not written'
      exit 1
    }
    if ($script:ClipTrace[-1] -ne 'offer-text') {
      Write-Result 'FAIL' 'self-test' 'the client offer was not recorded after it was written'
      exit 1
    }
  } finally {
    Remove-Item -LiteralPath $orderDir -Recurse -Force -ErrorAction SilentlyContinue
  }

  # The stats file can still be the startup snapshot when the frame report
  # is already complete. The waiter must skip that snapshot.
  $arrow = [string][char]0x2192
  $cpuLabel = 'H264' + $arrow + 'CPU'
  $readSnap = {
    $i = [int]$script:PollAt
    if ($i -ge $script:PollSnaps.Count) { $i = $script:PollSnaps.Count - 1 }
    else { $script:PollAt = $i + 1 }
    return ($script:PollSnaps[$i] | ConvertFrom-Json)
  }
  $script:PollSnaps = @(
    '{"sessions":[]}',
    '{"sessions":[{"shown":true,"stream":{"video":""}}]}',
    ('{"sessions":[{"shown":true,"status":"streaming","retries":0,"frames":11,"stream":{"video":"' + $cpuLabel + '"}}]}')
  )
  $script:PollAt = 0
  $polled = Wait-ForValue 5 0 $readSnap { param($Snap) Test-Decoder (Get-VideoLabel $Snap) 'CPU' }
  if ($script:PollAt -lt 3 -or -not (Test-Decoder (Get-VideoLabel $polled) 'CPU')) {
    Write-Result 'FAIL' 'self-test' 'the stats poll returned before the CPU video label was written'
    exit 1
  }
  $script:PollSnaps = @('{"sessions":[]}')
  $script:PollAt = 0
  $early = Wait-ForValue 0 0 $readSnap { param($Snap) Test-Decoder (Get-VideoLabel $Snap) 'CPU' }
  if (Test-Decoder (Get-VideoLabel $early) 'CPU' -or $script:PollAt -lt 1) {
    Write-Result 'FAIL' 'self-test' 'an empty stats snapshot counted as a CPU decode'
    exit 1
  }
  $script:PollSnaps = @(
    '{"input":{"keymap_sent":[]}}',
    '{"sessions":[{"shown":true,"status":"streaming","retries":1,"frames":11}],"input":{"keymap_sent":["keymap_sent klid=00000409 layout=us variant=- bytes=1 reason=start"]}}'
  )
  $script:PollAt = 0
  $keyed = Wait-ForValue 5 0 $readSnap {
    param($Snap)
    $live = Get-ShownSession $Snap
    return ((Get-KeymapSent $Snap).Count -ge 1 -and $null -ne $live -and $null -ne (Get-Field $live 'retries'))
  }
  if ($script:PollAt -lt 2 -or (Get-KeymapSent $keyed).Count -lt 1 -or [int](Get-Field (Get-ShownSession $keyed) 'retries') -ne 1) {
    Write-Result 'FAIL' 'self-test' 'the stats poll returned before keymap_sent and session retries were written'
    exit 1
  }
  $gpuLabel = 'GPU' + $arrow + 'GPU'
  $script:PollSnaps = @(
    '{"sessions":[]}',
    ('{"complete":true,"sessions":[{"shown":false,"status":"stopped","frames":8,"video":"' + $gpuLabel + '"}]}')
  )
  $script:PollAt = 0
  $closed = Wait-ForValue 5 0 $readSnap { param($Snap) Test-Decoder (Get-VideoLabel $Snap) 'GPU' }
  if ($script:PollAt -lt 2 -or -not (Test-Decoder (Get-VideoLabel $closed) 'GPU')) {
    Write-Result 'FAIL' 'self-test' 'a session video label with no stream sample was not a GPU decode'
    exit 1
  }
  $sampleFrag = '<p>caf' + [char]0x00E9 + ' ' + [char]::ConvertFromUtf32(0x1F600) + '</p>'
  $sampleCf = ConvertTo-CfHtml $sampleFrag
  $sampleCfText = $script:Utf8.GetString($sampleCf)
  if ($sampleCfText -notmatch 'StartFragment:([0-9]{10})\r\nEndFragment:([0-9]{10})') {
    Write-Result 'FAIL' 'self-test' 'ConvertTo-CfHtml did not emit valid fragment byte offsets'
    exit 1
  }
  $fragStart = [int]$Matches[1]
  $fragEnd = [int]$Matches[2]
  $slice = $script:Utf8.GetString($sampleCf, $fragStart, $fragEnd - $fragStart)
  if ($slice -ne $sampleFrag) {
    Write-Result 'FAIL' 'self-test' "ConvertTo-CfHtml fragment slice mismatch: $slice"
    exit 1
  }
  $cleanSessions = '{"complete":true,"end":"link","sessions":[{"id":0,"keys_down":0,"buttons_down":0},{"id":1,"keys_down":0,"buttons_down":0}]}' | ConvertFrom-Json
  $stuckSessions = '{"complete":true,"end":"bye","sessions":[{"id":0,"keys_down":1,"buttons_down":0}]}' | ConvertFrom-Json
  if (-not (Test-SessionsReleased $cleanSessions) -or (Test-SessionsReleased $stuckSessions)) {
    Write-Result 'FAIL' 'self-test' 'Test-SessionsReleased did not detect stuck keys or accept clean sessions'
    exit 1
  }
  Write-Result 'PASS' 'self-test' 'FAIL lines stay on the console, stdin has no BOM, a 200% resize grows by 80x64 physical pixels, a clipboard client offer waits for the host item, CF_HTML offsets match UTF-8 bytes, session release checks catch stuck keys, and stats are polled until the video label is written'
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

function Write-RawByte([IO.Stream]$Stream, [byte[]]$Bytes) {
  # Invoke so Windows PowerShell does not unroll the byte array into arguments.
  $write = [IO.Stream].GetMethod('Write', [type[]]@([byte[]], [int], [int]))
  $argv = New-Object object[] 3
  $argv[0] = $Bytes
  $argv[1] = 0
  $argv[2] = $Bytes.Length
  [void]$write.Invoke($Stream, $argv)
}

function Invoke-Remote {
  param([Parameter(ValueFromRemainingArguments = $true)][string[]]$RemoteArgs)
  if ($null -eq $script:HelperBytes -or $script:HelperBytes.Length -lt 2 -or $script:HelperBytes[0] -ne 0x23 -or $script:HelperBytes[1] -ne 0x21) {
    Write-Failure $script:Check 'the remote script does not start with a shebang'
  }
  $psi = New-Object System.Diagnostics.ProcessStartInfo
  $psi.FileName = $script:Ssh
  $all = @('-T', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=15', '--', $script:SshHost) + (Get-RemoteCommand @RemoteArgs)
  $psi.Arguments = Format-WinArgument $all
  $psi.UseShellExecute = $false
  $psi.RedirectStandardInput = $true
  $psi.RedirectStandardOutput = $true
  $psi.RedirectStandardError = $true
  $psi.CreateNoWindow = $true
  # Windows PowerShell 5.1 builds the stdin StreamWriter from
  # Console.InputEncoding. UTF-8 code page 65001 is a BOM encoding, and the
  # writer emits EF BB BF as soon as it is constructed, which bash then tries
  # to execute as the first line. UTF-8 with no preamble does not.
  $noBom = New-Object System.Text.UTF8Encoding $false
  if ($psi.PSObject.Properties['StandardInputEncoding']) {
    $psi.StandardInputEncoding = $noBom
  }
  $proc = New-Object System.Diagnostics.Process
  $proc.StartInfo = $psi
  $savedInput = $null
  try { $savedInput = [Console]::InputEncoding; [Console]::InputEncoding = $noBom } catch { $null = $_ }
  try {
    [void]$proc.Start()
    $outTask = $proc.StandardOutput.ReadToEndAsync()
    $errTask = $proc.StandardError.ReadToEndAsync()
    $stdin = $proc.StandardInput.BaseStream
    Write-RawByte $stdin $script:HelperBytes
    $stdin.Flush()
    $stdin.Close()
  } finally {
    if ($null -ne $savedInput) {
      try { [Console]::InputEncoding = $savedInput } catch { $null = $_ }
    }
  }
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

function Get-RemoteHtml {
  $out = Invoke-Remote 'clip-get-html'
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
  Write-Failure 'clipboard-html' 'remote html paste had no answer'
}

function Get-RemotePngLine([string]$Text) {
  foreach ($line in ($Text -split "`n")) {
    $trimmed = $line.Trim()
    if ($trimmed.StartsWith('PNG ')) { return $trimmed }
  }
  return ''
}

function Test-ByteArrayEqual([byte[]]$Left, [byte[]]$Right) {
  if ($null -eq $Left -or $null -eq $Right) { return $false }
  if ($Left.Length -ne $Right.Length) { return $false }
  for ($idx = 0; $idx -lt $Left.Length; $idx++) {
    if ($Left[$idx] -ne $Right[$idx]) { return $false }
  }
  return $true
}

function ConvertTo-CfHtml([string]$Fragment) {
  $prefix = "<html><body><!--StartFragment-->"
  $suffix = "<!--EndFragment--></body></html>"
  $hdrTemplate = "Version:0.9`r`nStartHTML:{0:D10}`r`nEndHTML:{1:D10}`r`nStartFragment:{2:D10}`r`nEndFragment:{3:D10}`r`n"
  $hdrSample = $hdrTemplate -f 0, 0, 0, 0
  $hdrLen = $script:Utf8.GetByteCount($hdrSample)
  $prefixLen = $script:Utf8.GetByteCount($prefix)
  $fragLen = $script:Utf8.GetByteCount($Fragment)
  $suffixLen = $script:Utf8.GetByteCount($suffix)
  $startHtml = $hdrLen
  $startFrag = $startHtml + $prefixLen
  $endFrag = $startFrag + $fragLen
  $endHtml = $endFrag + $suffixLen
  $header = $hdrTemplate -f $startHtml, $endHtml, $startFrag, $endFrag
  return ,$script:Utf8.GetBytes($header + $prefix + $Fragment + $suffix)
}

function Get-WheelStep($Stats, [string]$Direction) {
  $inputObj = Get-Field $Stats 'input'
  $steps = Get-Field $inputObj 'wheel_steps_sent'
  $val = Get-Field $steps $Direction
  if ($null -eq $val) { return [int64]0 }
  return [int64]$val
}

function Get-InputCount($Stats, [string]$FieldName) {
  $inputObj = Get-Field $Stats 'input'
  $val = Get-Field $inputObj $FieldName
  if ($null -eq $val) { return [int64]0 }
  return [int64]$val
}

function Test-SessionsReleased($Stats) {
  $sessions = Get-List (Get-Field $Stats 'sessions')
  if ($sessions.Count -lt 1) { return $false }
  foreach ($entry in $sessions) {
    $keysDown = Get-Field $entry 'keys_down'
    $buttonsDown = Get-Field $entry 'buttons_down'
    if ($null -eq $keysDown -or [int64]$keysDown -ne 0) { return $false }
    if ($null -eq $buttonsDown -or [int64]$buttonsDown -ne 0) { return $false }
  }
  return $true
}

function Test-LogContains([string]$LogDir, [string]$Needle) {
  if (-not (Test-Path -LiteralPath $LogDir)) { return $false }
  $files = Get-List (Get-ChildItem -LiteralPath $LogDir -File -ErrorAction SilentlyContinue)
  foreach ($file in $files) {
    if (-not $file.Name.EndsWith('.log')) { continue }
    try {
      if ([IO.File]::ReadAllText($file.FullName).Contains($Needle)) { return $true }
    } catch {
      $null = $_
    }
  }
  return $false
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

function Get-FinalApplied($Stats) {
  # The newest record the server actually applied. A sent size with no
  # applied_ms is still in flight and is not the view.
  $best = $null
  $bestMs = [int64]-1
  foreach ($record in (Get-List (Get-Field $Stats 'resizes'))) {
    $ms = Get-Field $record 'applied_ms'
    if ($null -eq $ms) { continue }
    $value = [int64]$ms
    if ($value -ge $bestMs) {
      $best = $record
      $bestMs = $value
    }
  }
  return $best
}

function Get-ResizePlan([int]$BaseW, [int]$BaseH, [int]$Dpi, [bool]$ThreadIsDpiAware) {
  # The client records physical client pixels and evens each side. The view
  # should grow by 80 by 64 of those pixels at every scale. Windows PowerShell
  # 5.1 is DPI-unaware, so a raw +80 there is 80 logical pixels and the
  # physical window grows by 80 * (dpi/96) (160 at 200%). A per-monitor thread
  # passes physical pixels. Without that, pass the logical delta that scales
  # back to 80 by 64 physical.
  if ($Dpi -lt 96) { $Dpi = 96 }
  $windowW = 80
  $windowH = 64
  $physicalW = 80
  $physicalH = 64
  if (-not $ThreadIsDpiAware -and $Dpi -ne 96) {
    $windowW = [int][Math]::Round((80 * 96.0) / $Dpi)
    $windowH = [int][Math]::Round((64 * 96.0) / $Dpi)
    $physicalW = [int][Math]::Round(($windowW * $Dpi) / 96.0)
    $physicalH = [int][Math]::Round(($windowH * $Dpi) / 96.0)
  }
  return [pscustomobject]@{
    WindowAddW = $windowW
    WindowAddH = $windowH
    ExpectedW  = ($BaseW + $physicalW) -band -2
    ExpectedH  = ($BaseH + $physicalH) -band -2
  }
}

function Get-ClipPhase {
  # Host copy, the file that proves it arrived, then the client offer, then
  # the host read. The client file must not exist while the host copy is the
  # offer in flight: the later offer revokes the earlier one before it is served.
  return ,@(
    [pscustomobject]@{ Name = 'clipboard-text'; HostSet = 'clip-set-text'; HostArrived = 'recv-text'; ClientOffer = 'offer-text'; ClientArrived = 'clip-get-text' },
    [pscustomobject]@{ Name = 'clipboard-text-crlf'; HostSet = 'clip-set-text-b64'; HostArrived = 'recv-utf16'; ClientOffer = 'offer-utf16'; ClientArrived = 'clip-get-text' },
    [pscustomobject]@{ Name = 'clipboard-png-alpha'; HostSet = 'clip-set-png'; HostArrived = 'recv-dibv5'; ClientOffer = 'offer-dibv5'; ClientArrived = 'clip-check-png' },
    [pscustomobject]@{ Name = 'clipboard-html'; HostSet = 'clip-set-html-b64'; HostArrived = 'recv-html'; ClientOffer = 'offer-html'; ClientArrived = 'clip-get-html' },
    [pscustomobject]@{ Name = 'clipboard-binary'; HostSet = 'clip-set-octet'; HostArrived = 'recv-octet'; ClientOffer = 'offer-octet'; ClientArrived = 'clip-get-octet' },
    [pscustomobject]@{ Name = 'clipboard-files'; HostSet = 'offer-tree'; HostArrived = 'recv-files'; ClientOffer = 'offer-files'; ClientArrived = 'hash-uris' }
  )
}

function Get-OnePhase([string]$Name) {
  foreach ($item in (Get-ClipPhase)) {
    if ($item.Name -eq $Name) { return $item }
  }
  return $null
}

function Add-ClipMark([string]$Step) {
  $script:ClipTrace += $Step
}

function Test-HostBeforeClient([string]$Name, [string[]]$Trace) {
  $phase = Get-OnePhase $Name
  if ($null -eq $phase) { return $false }
  $seenHost = $false
  $seenArrival = $false
  foreach ($step in (Get-List $Trace)) {
    if ($step -eq $phase.HostSet) { $seenHost = $true }
    if ($seenHost -and $step -eq $phase.HostArrived) { $seenArrival = $true }
    if ($step -eq $phase.ClientOffer) { return $seenArrival }
  }
  return $false
}

function Test-PublishAllowed([string]$Name) {
  $phase = Get-OnePhase $Name
  if ($null -eq $phase) { return $false }
  $trial = @()
  foreach ($step in @($script:ClipTrace)) { $trial += [string]$step }
  $trial += $phase.ClientOffer
  return (Test-HostBeforeClient $Name $trial)
}

function Publish-ClientOffer([string]$Name, [scriptblock]$Write) {
  $phase = Get-OnePhase $Name
  if ($null -eq $phase) {
    Write-Failure $Name 'unknown clipboard check'
  }
  if (-not (Test-PublishAllowed $Name)) {
    Write-Failure $Name 'client offer was published before the host item arrived'
  }
  & $Write
  Add-ClipMark $phase.ClientOffer
}

function Wait-UntilReady([string]$Name, [int]$Seconds, [int]$PauseMs, [string]$Detail, [scriptblock]$Done) {
  $deadline = (Get-Date).AddSeconds($Seconds)
  while ((Get-Date) -lt $deadline) {
    if (& $Done) { return }
    Start-Sleep -Milliseconds $PauseMs
  }
  Write-Failure $Name $Detail
}

# The stats file is rewritten about once a second, and once more at exit.
# A read in the gap after the frame report still has no session. Keep the
# last value when the wait ends so the caller can say what was missing.
function Wait-ForValue([int]$Seconds, [int]$PauseMs, [scriptblock]$Read, [scriptblock]$Ready) {
  $deadline = (Get-Date).AddSeconds($Seconds)
  $last = $null
  while ($true) {
    $last = & $Read
    if (& $Ready $last) { return $last }
    if ((Get-Date) -ge $deadline) { return $last }
    if ($PauseMs -gt 0) { Start-Sleep -Milliseconds $PauseMs }
  }
}

function Get-VideoLabel($Stats) {
  $shown = Get-ShownSession $Stats
  # The exit write puts the decoder on the session itself. A one-second
  # stream sample is not required, and a short session has none.
  $direct = [string](Get-Field $shown 'video')
  if ($direct) { return $direct }
  return [string](Get-Field (Get-Field $shown 'stream') 'video')
}

function Get-KeymapSent($Stats) {
  return Get-List (Get-Field (Get-Field $Stats 'input') 'keymap_sent')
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
    # Names present before this run. Cleanup removes gliff-* outputs that
    # are not in this list, including ones a killed headless server left
    # behind. Without the snapshot, nothing is removed.
    if ($script:MonCaptured) {
      $words += '--'
      foreach ($name in (Get-List $script:BeforeNames)) {
        if ($name) { $words += [string]$name }
      }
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
  # The last report is written as the process finishes. Returning on the
  # exit itself can observe the file from before that write.
  $exitGrace = $null
  while ((Get-Date) -lt $deadline) {
    $report = Read-JsonFile $Path
    $count = Get-Field $report 'frames'
    $hash = [string](Get-Field $report 'sha256')
    if ($null -ne $count -and [int64]$count -ge $Frames) {
      if (-not $NeedHash -or $hash -match '^[0-9a-f]{64}$') { return $report }
    }
    if ($null -ne $script:Proc -and $script:Proc.HasExited) {
      if ($null -eq $exitGrace) { $exitGrace = (Get-Date).AddSeconds(3) }
      if ((Get-Date) -ge $exitGrace) { return $report }
    }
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
  [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr dpiContext);
  [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr hwnd);
}
'@
  }

  $script:MonCaptured = $false
  $script:BeforeNames = @()
  $script:RunId = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ')
  $root = Join-Path $env:LOCALAPPDATA 'gliff-windows\e2e'
  $script:Run = Join-Path $root $script:RunId
  New-Item -ItemType Directory -Force -Path $script:Run | Out-Null
  $script:RemoteLog = Join-Path $script:Run 'remote-err.log'
  $script:Proc = $null
  $script:Check = 'remote-ready'

  $pidsBefore = Get-RemotePid
  $monBefore = Get-Monitor
  $script:BeforeNames = @()
  foreach ($mon in (Get-List $monBefore)) { $script:BeforeNames += [string]$mon.Name }
  $script:MonCaptured = $true
  $script:Began = $true
  $ready = Invoke-Remote 'begin' $script:RunId $ServerPath
  $sig = 'unknown'
  if ([string]$ready -match 'sig=([A-Za-z0-9._-]+)') { $sig = $Matches[1] }
  Write-Result 'PASS' 'remote-ready' "Hyprland instance $sig is answering. wl-clipboard, hyprctl and gliff-server are usable. The Wayland text clipboard was saved before any write."
  $script:Check = 'remote'

  $bridge = Join-Path $script:Run 'bridge'
  New-Item -ItemType Directory -Force -Path $bridge | Out-Null
  # The run id makes a repeat distinguishable from the text this run wrote.
  # The offer files are written later, after each host item has arrived.
  $script:HostMark = "e2e-from-host-$($script:RunId)"
  $script:ClientMark = "e2e-from-client-$($script:RunId)"
  $script:ClipTrace = @()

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
  $stats = Wait-ForValue 20 250 { Read-JsonFile $cpuStats } { param($Snap) Test-Decoder (Get-VideoLabel $Snap) 'CPU' }
  $video = Get-VideoLabel $stats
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
    $baseline = Get-FinalApplied (Read-JsonFile $cpuStats)
    if ($null -ne $baseline) { break }
    Start-Sleep -Milliseconds 250
  }
  if ($null -eq $baseline) {
    Write-Failure 'resize' "no applied resize in $cpuStats"
  }
  $baseW = [int](Get-Field $baseline 'width')
  $baseH = [int](Get-Field $baseline 'height')
  $baselineMs = [int64](Get-Field $baseline 'applied_ms')
  $owner = [uint32]0
  [void][E2eWindow]::GetWindowThreadProcessId($script:Hwnd, [ref]$owner)
  if ($owner -ne [uint32]$script:Proc.Id) {
    Write-Failure 'resize' 'the hwnd file is not this client process'
  }
  # DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2. Windows PowerShell 5.1 is not
  # DPI-aware, so GetWindowRect and SetWindowPos would otherwise use logical
  # pixels and a 200% display would double the 80 by 64 growth.
  $prevDpi = [IntPtr]::Zero
  $dpiAware = $false
  try {
    $prevDpi = [E2eWindow]::SetThreadDpiAwarenessContext([IntPtr](-4))
    $dpiAware = ($prevDpi -ne [IntPtr]::Zero)
  } catch {
    $null = $_
  }
  $moved = $false
  try {
    $dpi = 96
    try {
      $read = [int][E2eWindow]::GetDpiForWindow($script:Hwnd)
      if ($read -gt 0) { $dpi = $read }
    } catch {
      $null = $_
    }
    $plan = Get-ResizePlan $baseW $baseH $dpi $dpiAware
    $rect = New-Object E2eWindow+RECT
    [void][E2eWindow]::GetWindowRect($script:Hwnd, [ref]$rect)
    $flags = [uint32]0x0016
    $grownW = ($rect.Right - $rect.Left) + $plan.WindowAddW
    $grownH = ($rect.Bottom - $rect.Top) + $plan.WindowAddH
    $moved = [E2eWindow]::SetWindowPos($script:Hwnd, [IntPtr]::Zero, 0, 0, $grownW, $grownH, $flags)
  } finally {
    if ($dpiAware) {
      try { [void][E2eWindow]::SetThreadDpiAwarenessContext($prevDpi) } catch { $null = $_ }
    }
  }
  if (-not $moved) {
    Write-Failure 'resize' 'SetWindowPos failed on the client window'
  }
  $wantW = [int]$plan.ExpectedW
  $wantH = [int]$plan.ExpectedH
  $applied = $null
  $deadline = (Get-Date).AddSeconds(20)
  while ((Get-Date) -lt $deadline) {
    $record = Get-FinalApplied (Read-JsonFile $cpuStats)
    $appliedMs = Get-Field $record 'applied_ms'
    if ($null -ne $record -and $null -ne $appliedMs -and [int64]$appliedMs -gt $baselineMs -and [int](Get-Field $record 'width') -eq $wantW -and [int](Get-Field $record 'height') -eq $wantH) {
      $applied = $record
      break
    }
    Start-Sleep -Milliseconds 250
  }
  if ($null -eq $applied) {
    $saw = 'none'
    $final = Get-FinalApplied (Read-JsonFile $cpuStats)
    if ($null -ne $final) {
      $saw = "{0}x{1}" -f (Get-Field $final 'width'), (Get-Field $final 'height')
    }
    Write-Failure 'resize' "wanted a newer applied ${wantW}x${wantH}; last applied was $saw. See $cpuStats"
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
  $scaleNote = if ($dpiAware) { "per-monitor dpi $dpi" } else { "logical pixels at dpi $dpi" }
  Write-Result 'PASS' 'resize' "window grew by $($plan.WindowAddW)x$($plan.WindowAddH) physical-equivalent ($scaleNote); applied view and headless monitor are ${wantW}x${wantH}"

  # Last offer wins. Each check copies from the host and waits until that item
  # is stored, and only then publishes the client offer so it is the latest.
  $textPhase = Get-OnePhase 'clipboard-text'
  $script:Check = 'clipboard-text'
  Add-ClipMark $textPhase.HostSet
  Invoke-Remote $textPhase.HostSet $script:HostMark | Out-Null
  $recvText = Join-Path $bridge 'recv-text'
  Wait-UntilReady 'clipboard-text' 30 500 "host text did not arrive. See $bridge and $script:RemoteLog" {
    if (-not (Test-Path -LiteralPath $recvText)) { return $false }
    try { return ([IO.File]::ReadAllText($recvText) -eq $script:HostMark) } catch { return $false }
  }
  Add-ClipMark $textPhase.HostArrived
  Publish-ClientOffer 'clipboard-text' {
    [IO.File]::WriteAllText((Join-Path $bridge 'offer-text'), $script:ClientMark, $script:Utf8)
  }
  Wait-UntilReady 'clipboard-text' 30 1000 "client text did not arrive on the host. See $bridge and $script:RemoteLog" {
    return ((Get-RemoteText) -eq $script:ClientMark)
  }
  Add-ClipMark $textPhase.ClientArrived
  Write-Result 'PASS' 'clipboard-text' 'host to client, then client to host'

  $octetPhase = Get-OnePhase 'clipboard-binary'
  $script:Check = 'clipboard-binary'
  $octet = New-Object byte[] 1048576
  [System.Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($octet)
  $offerOctet = Join-Path $bridge 'offer-octet'
  Add-ClipMark $octetPhase.HostSet
  $hostOctet = Get-HashLine (Invoke-Remote $octetPhase.HostSet $script:RunId)
  if (-not $hostOctet.ContainsKey('octet')) {
    Write-Failure 'clipboard-binary' 'the host did not publish its 1 MiB item'
  }
  $recvOctet = Join-Path $bridge 'recv-octet'
  Wait-UntilReady 'clipboard-binary' 40 500 "the client did not store the host 1 MiB item. See $bridge" {
    if (-not (Test-Path -LiteralPath $recvOctet)) { return $false }
    try { return ((Get-FileSha256 $recvOctet) -eq $hostOctet['octet']) } catch { return $false }
  }
  Add-ClipMark $octetPhase.HostArrived
  Publish-ClientOffer 'clipboard-binary' {
    Remove-Item -LiteralPath (Join-Path $bridge 'offer-text') -ErrorAction SilentlyContinue
    [IO.File]::WriteAllBytes($offerOctet, $octet)
  }
  $localOctetHash = Get-FileSha256 $offerOctet
  Wait-UntilReady 'clipboard-binary' 40 1000 'the host did not paste the 1 MiB client offer' {
    $pasted = Get-HashLine (Invoke-Remote $octetPhase.ClientArrived $script:RunId)
    return ($pasted.ContainsKey('octet') -and $pasted['octet'] -eq $localOctetHash)
  }
  Add-ClipMark $octetPhase.ClientArrived
  Write-Result 'PASS' 'clipboard-binary' '1 MiB application/octet-stream, host to client then client to host'

  $filePhase = Get-OnePhase 'clipboard-files'
  $script:Check = 'clipboard-files'
  $stageFiles = Join-Path $bridge 'stage-files'
  New-Item -ItemType Directory -Force -Path (Join-Path $stageFiles 'photos\sub') | Out-Null
  $bin = New-Object byte[] 65536
  [System.Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bin)
  [IO.File]::WriteAllBytes((Join-Path $stageFiles 'photos\a.bin'), $bin)
  [IO.File]::WriteAllText((Join-Path $stageFiles 'photos\sub\b.txt'), 'from-client', $script:Utf8)
  [IO.File]::WriteAllText((Join-Path $stageFiles 'solo.txt'), 'solo-client', $script:Utf8)
  Add-ClipMark $filePhase.HostSet
  $hostTree = Get-HashLine (Invoke-Remote $filePhase.HostSet $script:RunId)
  $recvFiles = Join-Path $bridge 'recv-files'
  Wait-UntilReady 'clipboard-files' 40 500 "the client did not store the host file tree. See $recvFiles" {
    if (-not (Test-Path -LiteralPath $recvFiles)) { return $false }
    try { return (Test-SameHash $hostTree (Get-TreeHash $recvFiles)) } catch { return $false }
  }
  Add-ClipMark $filePhase.HostArrived
  $offerFiles = Join-Path $bridge 'offer-files'
  Publish-ClientOffer 'clipboard-files' {
    Remove-Item -LiteralPath $offerOctet -ErrorAction SilentlyContinue
    if (Test-Path -LiteralPath $offerFiles) {
      Remove-Item -LiteralPath $offerFiles -Recurse -Force
    }
    Rename-Item -LiteralPath $stageFiles -NewName 'offer-files'
  }
  $localTree = Get-TreeHash $offerFiles
  Wait-UntilReady 'clipboard-files' 40 1000 'the host did not receive the client file tree' {
    $pastedTree = Get-HashLine (Invoke-Remote $filePhase.ClientArrived)
    return (Test-SameHash $localTree $pastedTree)
  }
  Add-ClipMark $filePhase.ClientArrived
  Write-Result 'PASS' 'clipboard-files' 'photos/a.bin (64 KiB), photos/sub/b.txt and solo.txt, host to client then client to host'

  $emoji = [char]::ConvertFromUtf32(0x1F600)
  $crlfPhase = Get-OnePhase 'clipboard-text-crlf'
  $script:Check = 'clipboard-text-crlf'
  $hostMultiText = "host one`nline two $emoji`n$($script:RunId)"
  $wantHostUtf16 = [Text.Encoding]::Unicode.GetBytes($hostMultiText + "`0")
  $clientCrlfText = "line one`r`nline two $emoji`r`n$($script:RunId)"
  $wantClientLfText = "line one`nline two $emoji`n$($script:RunId)"
  $clientUtf16Bytes = [Text.Encoding]::Unicode.GetBytes($clientCrlfText + "`0")
  $hostMultiB64 = [Convert]::ToBase64String($script:Utf8.GetBytes($hostMultiText))
  Add-ClipMark $crlfPhase.HostSet
  Invoke-Remote $crlfPhase.HostSet $hostMultiB64 | Out-Null
  $recvUtf16 = Join-Path $bridge 'recv-utf16'
  Wait-UntilReady 'clipboard-text-crlf' 30 500 "host multi-line emoji UTF-16 text did not arrive. See $bridge and $script:RemoteLog" {
    if (-not (Test-Path -LiteralPath $recvUtf16)) { return $false }
    try { return (Test-ByteArrayEqual ([IO.File]::ReadAllBytes($recvUtf16)) $wantHostUtf16) } catch { return $false }
  }
  Add-ClipMark $crlfPhase.HostArrived
  $offerUtf16 = Join-Path $bridge 'offer-utf16'
  Publish-ClientOffer 'clipboard-text-crlf' {
    if (Test-Path -LiteralPath $offerFiles) {
      Remove-Item -LiteralPath $offerFiles -Recurse -Force
    }
    Remove-Item -LiteralPath (Join-Path $bridge 'offer-text') -ErrorAction SilentlyContinue
    [IO.File]::WriteAllBytes($offerUtf16, $clientUtf16Bytes)
  }
  Wait-UntilReady 'clipboard-text-crlf' 30 1000 "client CRLF + emoji text did not arrive normalized to LF on the host. See $bridge and $script:RemoteLog" {
    return ((Get-RemoteText) -eq $wantClientLfText)
  }
  Add-ClipMark $crlfPhase.ClientArrived
  Write-Result 'PASS' 'clipboard-text-crlf' 'multi-line CRLF + emoji normalized to LF and survived both directions'

  $pngPhase = Get-OnePhase 'clipboard-png-alpha'
  $script:Check = 'clipboard-png-alpha'
  Add-ClipMark $pngPhase.HostSet
  $hostPngLine = Get-RemotePngLine (Invoke-Remote $pngPhase.HostSet $script:RunId)
  if ($hostPngLine -ne 'PNG 2 2 6 255,16,32,128,16,240,64,255,32,64,240,200,200,180,40,0') {
    Write-Failure 'clipboard-png-alpha' "unexpected host PNG publication: $hostPngLine"
  }
  $recvDib = Join-Path $bridge 'recv-dibv5'
  $wantDibPixels = [byte[]]@(
    240, 64, 32, 200,  40, 180, 200, 0,
    32, 16, 255, 128,  64, 240, 16, 255
  )
  Wait-UntilReady 'clipboard-png-alpha' 30 500 "host transparent PNG did not convert to upright BGRA CF_DIBV5. See $bridge" {
    if (-not (Test-Path -LiteralPath $recvDib)) { return $false }
    try {
      $dibRaw = [IO.File]::ReadAllBytes($recvDib)
      if ($dibRaw.Length -ne 140) { return $false }
      $hdrSize = [BitConverter]::ToUInt32($dibRaw, 0)
      $dibW = [BitConverter]::ToInt32($dibRaw, 4)
      $dibH = [BitConverter]::ToInt32($dibRaw, 8)
      $dibBpp = [BitConverter]::ToUInt16($dibRaw, 14)
      if ($hdrSize -ne 124 -or $dibW -ne 2 -or $dibH -ne 2 -or $dibBpp -ne 32) { return $false }
      $tail = New-Object byte[] 16
      [Array]::Copy($dibRaw, 124, $tail, 0, 16)
      return (Test-ByteArrayEqual $tail $wantDibPixels)
    } catch { return $false }
  }
  Add-ClipMark $pngPhase.HostArrived
  $clientDib = [IO.File]::ReadAllBytes($recvDib)
  # Replace top-left pixel (row 0 = second row in bottom-up DIB, offset 132)
  # with RGBA (10, 200, 90, 128) => BGRA (90, 200, 10, 128).
  $clientDib[132] = 90
  $clientDib[133] = 200
  $clientDib[134] = 10
  $clientDib[135] = 128
  $offerDib = Join-Path $bridge 'offer-dibv5'
  Publish-ClientOffer 'clipboard-png-alpha' {
    Remove-Item -LiteralPath $offerUtf16 -ErrorAction SilentlyContinue
    [IO.File]::WriteAllBytes($offerDib, $clientDib)
  }
  $wantClientPng = 'PNG 2 2 6 10,200,90,128,16,240,64,255,32,64,240,200,200,180,40,0'
  Wait-UntilReady 'clipboard-png-alpha' 30 1000 "transparent PNG did not round-trip back to host intact. See $bridge and $script:RemoteLog" {
    $gotPng = Get-RemotePngLine (Invoke-Remote $pngPhase.ClientArrived $script:RunId)
    return ($gotPng -eq $wantClientPng)
  }
  Add-ClipMark $pngPhase.ClientArrived
  Write-Result 'PASS' 'clipboard-png-alpha' '2x2 transparent RGBA PNG (alpha=128) round-tripped through CF_DIBV5 without flip or R/B swap'

  $htmlPhase = Get-OnePhase 'clipboard-html'
  $script:Check = 'clipboard-html'
  $hostHtmlFrag = '<p>host caf' + [char]0x00E9 + ' ' + [char]0x65E5 + [char]0x672C + ' ' + $emoji + ' ' + $script:RunId + '</p>'
  $clientHtmlFrag = '<p>client caf' + [char]0x00E9 + ' ' + [char]0x65E5 + [char]0x672C + ' ' + $emoji + ' ' + $script:RunId + '</p>'
  $hostHtmlB64 = [Convert]::ToBase64String($script:Utf8.GetBytes($hostHtmlFrag))
  Add-ClipMark $htmlPhase.HostSet
  Invoke-Remote $htmlPhase.HostSet $hostHtmlB64 | Out-Null
  $recvHtml = Join-Path $bridge 'recv-html'
  Wait-UntilReady 'clipboard-html' 30 500 "host HTML did not arrive as CF_HTML. See $bridge and $script:RemoteLog" {
    if (-not (Test-Path -LiteralPath $recvHtml)) { return $false }
    try {
      $cfText = $script:Utf8.GetString([IO.File]::ReadAllBytes($recvHtml))
      return ($cfText.Contains('Version:0.9') -and $cfText.Contains('<!--StartFragment-->') -and $cfText.Contains($hostHtmlFrag))
    } catch { return $false }
  }
  Add-ClipMark $htmlPhase.HostArrived
  $offerHtml = Join-Path $bridge 'offer-html'
  $clientCfHtml = ConvertTo-CfHtml $clientHtmlFrag
  $wantClientHtml = '<meta http-equiv="content-type" content="text/html; charset=utf-8">' + $clientHtmlFrag
  Publish-ClientOffer 'clipboard-html' {
    Remove-Item -LiteralPath $offerDib -ErrorAction SilentlyContinue
    [IO.File]::WriteAllBytes($offerHtml, $clientCfHtml)
  }
  Wait-UntilReady 'clipboard-html' 30 1000 "client CF_HTML did not arrive as text/html on host. See $bridge and $script:RemoteLog" {
    return ((Get-RemoteHtml) -eq $wantClientHtml)
  }
  Add-ClipMark $htmlPhase.ClientArrived
  Write-Result 'PASS' 'clipboard-html' 'CF_HTML <-> text/html with non-ASCII UTF-8 round-tripped both directions'

  $script:Check = 'keymap'
  $stats = Wait-ForValue 15 250 { Read-JsonFile $cpuStats } { param($Snap) (Get-KeymapSent $Snap).Count -ge 1 }
  $sent = Get-KeymapSent $stats
  if ($sent.Count -lt 1) {
    Write-Failure 'keymap' 'input.keymap_sent is empty'
  }
  Wait-UntilReady 'keymap' 15 1000 'hyprctl devices lists no keyboard whose name contains gliff' {
    $devices = Invoke-Remote 'devices'
    foreach ($line in ($devices -split "`n")) {
      if ($line.ToLower().Contains('gliff')) { return $true }
    }
    return $false
  }
  Write-Result 'PASS' 'keymap' 'a keymap was sent and a gliff virtual keyboard is present'

  if ($IncludeTyping) {
    $script:Check = 'typing'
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
    if (-not $typedOk) {
      Invoke-Remote 'type-end' $script:RunId | Out-Null
      $script:Typing = $false
      Write-Failure 'typing' "the focused terminal did not receive gliffe2e. See $bridge and $script:RemoteLog. This check assumes a US layout on this machine."
    }
    Write-Result 'PASS' 'typing' 'gliffe2e landed in the terminal the script started'

    $script:Check = 'input-burst'
    [IO.File]::WriteAllText((Join-Path $bridge 'burst.txt'), 'motions=32 wheel=3 smooth=4 keys=burst99', $script:Utf8)
    $burstDone = Join-Path $bridge 'burst.done'
    $burstOk = $false
    $deadline = (Get-Date).AddSeconds(20)
    while ((Get-Date) -lt $deadline) {
      if (Test-Path -LiteralPath $burstDone) {
        $burstBody = Get-RemoteTextFromType
        $burstStats = Read-JsonFile $cpuStats
        $vPlus = Get-WheelStep $burstStats 'vertical+'
        $vMinus = Get-WheelStep $burstStats 'vertical-'
        $hPlus = Get-WheelStep $burstStats 'horizontal+'
        $hMinus = Get-WheelStep $burstStats 'horizontal-'
        $smoothSent = Get-InputCount $burstStats 'smooth_scrolls_sent'
        $stopsSent = Get-InputCount $burstStats 'scroll_stops_sent'
        if ($burstBody -eq 'gliffe2eburst99' -and $vPlus -ge 3 -and $vMinus -ge 3 -and $hPlus -ge 3 -and $hMinus -ge 3 -and $smoothSent -ge 4 -and $stopsSent -ge 1) {
          $burstOk = $true
          break
        }
      }
      Start-Sleep -Milliseconds 300
    }
    Invoke-Remote 'type-end' $script:RunId | Out-Null
    $script:Typing = $false
    if (-not $burstOk) {
      Write-Failure 'input-burst' "pointer/wheel/key burst did not complete cleanly. See $bridge and $cpuStats"
    }
    Write-Result 'PASS' 'input-burst' '32 pointer motions, 4-direction wheel steps, smooth scroll + stop, and key burst delivered cleanly'
  } else {
    Write-Result 'SKIP' 'typing' 'opt in with -IncludeTyping. It focuses a terminal on the Linux host and moves that pointer. Positions are US scan codes, so the layout on this machine must be US.'
    Write-Result 'SKIP' 'input-burst' 'opt in with -IncludeTyping. Sends a pointer, wheel, and key burst to the focused typing terminal.'
  }

  $script:Check = 'reconnect'
  $stats = Wait-ForValue 15 250 { Read-JsonFile $cpuStats } {
    param($Snap)
    $live = Get-ShownSession $Snap
    return ($null -ne $live -and $null -ne (Get-Field $live 'retries'))
  }
  $shown = Get-ShownSession $stats
  if ($null -eq $shown -or $null -eq (Get-Field $shown 'retries')) {
    Write-Failure 'reconnect' "no session retries in $cpuStats"
  }
  $retriesBefore = [int](Get-Field $shown 'retries')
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
  $cpuFinal = Wait-ForValue 10 200 { Read-JsonFile $cpuStats } { param($Snap) (Get-Field $Snap 'complete') -eq $true }
  if ($IncludeTyping) {
    if (-not (Test-SessionsReleased $cpuFinal)) {
      Write-Failure 'input-burst' "stuck keys or buttons remained in $cpuStats after burst + reconnect + close"
    }
    if (-not (Test-LogContains $cpuLogs 'ended: the client said Bye; ssh exit 0')) {
      Write-Failure 'input-burst' "client log in $cpuLogs did not record clean Bye exit (ended: the client said Bye; ssh exit 0)"
    }
  }

  $sharpConfig = Join-Path $script:Run 'sharp-config'
  $sharpLogs = Join-Path $script:Run 'sharp-logs'
  $sharpStats = Join-Path $script:Run 'sharp-stats.json'
  $sharpFrames = Join-Path $script:Run 'sharp-frames.json'
  $sharpBridge = Join-Path $script:Run 'sharp-bridge'
  $script:Check = 'frames-sharp'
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
    if (-not $script:Proc.WaitForExit(20000)) { Close-GliffClient }
  }
  $sharpStatsObj = Wait-ForValue 15 250 { Read-JsonFile $sharpStats } { param($Snap) [bool](Get-VideoLabel $Snap) }
  Close-GliffClient
  $null = Add-TrackedServer $beforeSharp
  $sharpCount = Get-Field $sharpReport 'frames'
  $sharpSampling = [string](Get-Field $sharpReport 'sampling')
  $sharpVideo = Get-VideoLabel $sharpStatsObj
  if (-not (Test-Decoder $sharpVideo 'CPU')) {
    Write-Failure 'frames-sharp' "the stats video label is not a CPU decode. See $sharpStats"
  }
  if ($null -eq $sharpCount -or [int64]$sharpCount -lt $script:Frames -or $sharpSampling -ne '444') {
    Write-Failure 'frames-sharp' "wanted sampling 444. See $sharpFrames"
  }
  Write-Result 'PASS' 'frames-sharp' "sharp colour, sampling 444 (Dual420), video $sharpVideo"

  $gpuConfig = Join-Path $script:Run 'gpu-config'
  $gpuLogs = Join-Path $script:Run 'gpu-logs'
  $gpuStats = Join-Path $script:Run 'gpu-stats.json'
  $gpuFrames = Join-Path $script:Run 'gpu-frames.json'
  $gpuBridge = Join-Path $script:Run 'gpu-bridge'
  $script:Check = 'frames-gpu'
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
  if ($null -ne $script:Proc -and -not $script:Proc.HasExited) {
    if (-not $script:Proc.WaitForExit(20000)) { Close-GliffClient }
  }
  $gpuStatsObj = Wait-ForValue 15 250 { Read-JsonFile $gpuStats } { param($Snap) [bool](Get-VideoLabel $Snap) }
  Close-GliffClient
  $null = Add-TrackedServer $beforeGpu
  $gpuCount = Get-Field $gpuReport 'frames'
  if ($null -eq $gpuCount -or [int64]$gpuCount -lt $script:Frames) {
    Write-Failure 'frames-gpu' "no decoded frames. See $gpuFrames"
  }
  $gpuVideo = Get-VideoLabel $gpuStatsObj
  if (Test-Decoder $gpuVideo 'GPU') {
    Write-Result 'PASS' 'frames-gpu' "video $gpuVideo"
  } elseif (Test-Decoder $gpuVideo 'CPU') {
    Write-Result 'SKIP' 'frames-gpu' "frames arrived but this machine decoded on the CPU ($gpuVideo)"
  } else {
    Write-Failure 'frames-gpu' "frames arrived but the video label is missing. See $gpuStats"
  }

  $exitOnlyDir = Join-Path $script:Run 'exit-only'
  $exitOnlyConfig = Join-Path $exitOnlyDir 'config'
  $exitOnlyLogs = Join-Path $exitOnlyDir 'logs'
  $exitOnlyStats = Join-Path $exitOnlyDir 'stats.json'
  $exitOnlyBridge = Join-Path $exitOnlyDir 'bridge'
  $script:Check = 'exit-after-frames-only'
  Write-MachineConfig $exitOnlyConfig $false $false
  $beforeExitOnly = Get-RemotePid
  Invoke-GliffClient @(
    '--headless', '--no-activate', '--no-clipboard',
    '--exit-after-frames', "$script:Frames",
    '--config-dir', $exitOnlyConfig,
    '--log-dir', $exitOnlyLogs,
    '--stats-out', $exitOnlyStats,
    '--e2e-dir', $exitOnlyBridge,
    '--server-path', $ServerPath,
    '--ssh', $Ssh,
    $script:SshHost
  )
  $script:Hwnd = Read-OwnedHwnd $exitOnlyBridge
  $exitedClean = $false
  $exitOnlyCode = -1
  if ($null -ne $script:Proc) {
    $exitedClean = $script:Proc.WaitForExit(45000)
    if ($exitedClean) { $exitOnlyCode = $script:Proc.ExitCode }
  }
  Close-GliffClient
  $null = Add-TrackedServer $beforeExitOnly
  if (-not $exitedClean -or $exitOnlyCode -ne 0) {
    Write-Failure 'exit-after-frames-only' "client did not exit cleanly with code 0 within 45s (exited=$exitedClean code=$exitOnlyCode). See $exitOnlyStats"
  }
  $exitOnlyStatsObj = Wait-ForValue 10 200 { Read-JsonFile $exitOnlyStats } { param($Snap) (Get-Field $Snap 'complete') -eq $true }
  $exitOnlyShown = Get-ShownSession $exitOnlyStatsObj
  $exitOnlyFrames = Get-Field $exitOnlyShown 'frames'
  $exitOnlyEnd = [string](Get-Field $exitOnlyStatsObj 'end')
  if ($null -eq $exitOnlyFrames -or [int64]$exitOnlyFrames -lt $script:Frames -or $exitOnlyEnd -ne 'bye') {
    Write-Failure 'exit-after-frames-only' "expected at least $script:Frames frames and end=bye (got frames=$exitOnlyFrames end=$exitOnlyEnd). See $exitOnlyStats"
  }
  $strayReports = @()
  foreach ($entry in (Get-List (Get-ChildItem -LiteralPath $exitOnlyDir -Recurse -File -ErrorAction SilentlyContinue))) {
    if ($entry.Name -like '*frame*.json') { $strayReports += $entry }
  }
  if ($strayReports.Count -ne 0) {
    Write-Failure 'exit-after-frames-only' "unexpected frame report written without --frame-report: $($strayReports[0].FullName)"
  }
  Write-Result 'PASS' 'exit-after-frames-only' "exited 0 after $exitOnlyFrames frames with end=bye and no frame report written"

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
