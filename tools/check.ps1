# Runs FastClip on this PC for about a minute and reports how it did. Everything stays in $Out.
# Clips are only measured (length, size, streams), never opened or sent anywhere.
param([string]$Exe = "$PSScriptRoot\fastclip.exe", [string]$Out = "$PSScriptRoot\check")
$ErrorActionPreference = 'Continue'
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class W {
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindowW(string c, string t);
  [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] public static extern IntPtr SendMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);
}
'@
function Win($c) { [W]::FindWindowW($c, [NullString]::Value) }
function Status { $v = [int64][W]::SendMessageW((Win 'FastClipRecorder'), 0x8001, 0, 0)
  $n = 'Starting','Holding','Waiting','Paused','Failed'
  "{0}, recording={1}, taken hotkeys={2}, held={3}s" -f $n[$v -band 15], (($v -shr 4) -band 1), (($v -shr 5) -band 7), (($v -shr 16) / 10) }
$log = "$env:LOCALAPPDATA\FastClip\log.txt"; $cfg = "$env:APPDATA\FastClip\settings.txt"
& $Exe --quit | Out-Null; Start-Sleep 1
Remove-Item $log -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $Out, (Split-Path $cfg) | Out-Null
$had = Test-Path $cfg; if ($had) { Copy-Item $cfg "$Out\settings.backup" -Force }
"seconds=20`nfolder=$Out\clips`n" | Set-Content $cfg -Encoding ascii
"== PC"; Get-CimInstance Win32_VideoController | ForEach-Object { "{0}  driver {1}  {2}x{3}@{4}" -f $_.Name, $_.DriverVersion, $_.CurrentHorizontalResolution, $_.CurrentVerticalResolution, $_.CurrentRefreshRate }
(Get-CimInstance Win32_OperatingSystem).Caption + ' build ' + [Environment]::OSVersion.Version.Build
Start-Process $Exe --recorder; Start-Sleep 8
"== after 8 s: $(Status)"
$p = Get-Process fastclip | Select-Object -First 1; $c0 = $p.TotalProcessorTime.TotalSeconds
Start-Sleep 20; $p.Refresh()
"== CPU over 20 s: {0:N2}% of one core" -f (($p.TotalProcessorTime.TotalSeconds - $c0) / 20 * 100)
$priv = (Get-Counter "\Process(fastclip)\Working Set - Private" -ErrorAction SilentlyContinue).CounterSamples.CookedValue
"== memory: private working set {0:N1} MB, commit {1:N1} MB, working set {2:N1} MB, threads {3}" -f ($priv/1MB), ($p.PrivateMemorySize64/1MB), ($p.WorkingSet64/1MB), $p.Threads.Count
"== status: $(Status)"
$h = Win 'FastClipRecorder'
[W]::PostMessageW($h, 0x8003, 20, 0) | Out-Null; Start-Sleep 3
[W]::PostMessageW($h, 0x8003, 5, 0) | Out-Null; Start-Sleep 3
[W]::PostMessageW($h, 0x8004, 0, 0) | Out-Null; Start-Sleep 6; "== while recording: $(Status)"
[W]::PostMessageW($h, 0x8004, 0, 0) | Out-Null; Start-Sleep 3
"== window"; Start-Process $Exe; Start-Sleep 5
Get-Process fastclip | ForEach-Object { "pid {0}: working set {1:N1} MB, commit {2:N1} MB" -f $_.Id, ($_.WorkingSet64/1MB), ($_.PrivateMemorySize64/1MB) }
$ui = Win 'FastClipWindow'; if ($ui -ne 0) { [W]::PostMessageW($ui, 0x10, 0, 0) | Out-Null } else { 'NO WINDOW' }
"== clips"; $sh = New-Object -ComObject Shell.Application
Get-ChildItem "$Out\clips" -Recurse -File | ForEach-Object { $f = $sh.Namespace($_.DirectoryName).ParseName($_.Name)
  "{0} bytes  length {1}  {2}x{3}  fps {4}  bitrate {5}" -f $_.Length, $f.ExtendedProperty('System.Media.Duration'), $f.ExtendedProperty('System.Video.FrameWidth'), $f.ExtendedProperty('System.Video.FrameHeight'), $f.ExtendedProperty('System.Video.FrameRate'), $f.ExtendedProperty('System.Video.TotalBitrate')
  if (Get-Command ffprobe -ErrorAction SilentlyContinue) { ffprobe -v error -show_entries stream=codec_name,profile,width,height,avg_frame_rate,nb_frames,duration -of compact $_.FullName } }
"== engine"; Get-Content "$env:LOCALAPPDATA\FastClip\engine.txt" -ErrorAction SilentlyContinue
"== log"; Get-Content $log -ErrorAction SilentlyContinue
& $Exe --quit | Out-Null; Start-Sleep 2
"== left running: $(@(Get-Process fastclip -ErrorAction SilentlyContinue).Count)"
if ($had) { Copy-Item "$Out\settings.backup" $cfg -Force } else { Remove-Item $cfg -ErrorAction SilentlyContinue }
