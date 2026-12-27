# What the running WinRust programs cost while nobody touches the PC. Changes nothing, needs no admin rights.
#   idle.ps1            measure and compare with the limits; exit code 1 when one is exceeded
#   idle.ps1 -BuiltOnly  only programs that are the ones in payload\ (release.ps1: an older installed copy says nothing about this build)
# Take your hands off the mouse for the 20 seconds: a measurement with input in it is repeated, three times at most.
param([switch]$BuiltOnly, [int]$Seconds = 20)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
# cpu: % of one core; wakes: thread switches a second; mb: private memory. About twice what was measured: a limit is for a
# program that got worse, not for a busy minute. Lower them when a program gets better.
$limits = [ordered]@{
    'topbar'        = @{ cpu = 1.0; wakes = 100; mb = 80 }
    'rust-explorer' = @{ cpu = 1.0; wakes = 40;  mb = 120 }
    'rs'            = @{ cpu = 0.5; wakes = 40;  mb = 110 }
    'rs-launcher'   = @{ cpu = 0.5; wakes = 40;  mb = 25 }
}
Add-Type -Namespace WinRust -Name Input -MemberDefinition @'
[DllImport("user32.dll")] static extern bool GetLastInputInfo(uint[] i);
public static uint Last() { var i = new uint[] { 8, 0 }; GetLastInputInfo(i); return i[1]; }
[DllImport("kernel32.dll")] static extern IntPtr OpenProcess(uint access, bool inherit, int id);
[DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
[DllImport("kernel32.dll", CharSet = CharSet.Unicode)] static extern bool QueryFullProcessImageNameW(IntPtr h, uint f, System.Text.StringBuilder s, ref int n);
// also of an elevated program, whose path WMI does not tell
public static string Exe(int id) {
    var h = OpenProcess(0x1000, false, id); var s = new System.Text.StringBuilder(1024); int n = s.Capacity;
    var ok = h != IntPtr.Zero && QueryFullProcessImageNameW(h, 0, s, ref n); CloseHandle(h); return ok ? s.ToString() : null;
}
'@
function Look {
    $names = @($limits.Keys)
    $r = @{ at = [Diagnostics.Stopwatch]::GetTimestamp(); p = @{}; t = @{} }
    foreach ($p in Get-CimInstance Win32_PerfRawData_PerfProc_Process) {
        $n = $p.Name -replace '#\d+$', ''
        if ($names -contains $n) { $r.p[[int]$p.IDProcess] = @{ name = $n; cpu = $p.PercentProcessorTime; mb = $p.PrivateBytes / 1MB } }
    }
    foreach ($t in Get-CimInstance Win32_PerfRawData_PerfProc_Thread) {
        if ($r.p.ContainsKey([int]$t.IDProcess)) { $r.t["$($t.IDProcess)/$($t.IDThread)"] = $t.ContextSwitchesPersec }
    }
    $r
}
for ($try = 1; $try -le 3; $try++) {
    $a = Look; $was = [WinRust.Input]::Last()
    Start-Sleep $Seconds
    $calm = [WinRust.Input]::Last() -eq $was
    $b = Look
    if ($calm) { break }
}
$secs = ($b.at - $a.at) / [Diagnostics.Stopwatch]::Frequency
$over = 0; $seen = @{}
foreach ($id in $b.p.Keys) {
    if (-not $a.p.ContainsKey($id)) { continue }
    $p = $b.p[$id]; $l = $limits[$p.name]
    if ($BuiltOnly) {
        $exe = [WinRust.Input]::Exe($id)
        if (-not $exe -or -not (Test-Path "$root\payload\$($p.name).exe")) { continue }
        if ((Get-FileHash $exe).Hash -ne (Get-FileHash "$root\payload\$($p.name).exe").Hash) { continue }
    }
    $seen[$p.name] = $true
    $cpu = ($p.cpu - $a.p[$id].cpu) / 1e5 / $secs
    $sw = 0; foreach ($k in $b.t.Keys) { if ($k.StartsWith("$id/") -and $a.t.ContainsKey($k)) { $sw += $b.t[$k] - $a.t[$k] } }
    $wakes = $sw / $secs
    $bad = @(if ($cpu -gt $l.cpu) { 'CPU' }; if ($wakes -gt $l.wakes) { 'wakeups' }; if ($p.mb -gt $l.mb) { 'memory' })
    $note = if (-not $bad) { 'ok' } elseif ($calm) { $over++; "TOO MUCH: $($bad -join ', ')" } else { "above the limit, but the PC was in use: $($bad -join ', ')" }
    '{0,-14} CPU {1,5:N2}% (max {2})   wakeups {3,5:N0}/s (max {4})   memory {5,4:N0} MB (max {6})   {7}' -f $p.name, $cpu, $l.cpu, $wakes, $l.wakes, $p.mb, $l.mb, $note
}
foreach ($n in $limits.Keys) { if (-not $seen[$n]) { "{0,-14} NOT MEASURED: {1}" -f $n, $(if ($BuiltOnly) { 'this build is not running here (or its file cannot be seen without admin rights)' } else { 'not running' }) } }
if (-not $calm) { 'The keyboard or the mouse was used in all three measurements: they say little.' }
if ($over) { exit 1 }
