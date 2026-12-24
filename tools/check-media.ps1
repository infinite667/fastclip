# Records a few seconds, plays the part of Counter-Strike 2 to get a highlight, then tries sound, thumbnails, playback and shrinking on that clip.
# Only measurements are printed. The clip is deleted at the end.
param([string]$Exe = "$PSScriptRoot\fastclip.exe", [string]$Out = "$PSScriptRoot\check-media")
. { Add-Type @'
using System; using System.Runtime.InteropServices;
public static class W2 {
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindowW(string c, string t);
  [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);
}
'@ }
$cfg = "$env:APPDATA\FastClip\settings.txt"; $data = "$env:LOCALAPPDATA\FastClip"
$ran = Get-Process fastclip -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Path
Start-Process $Exe --quit -Wait
New-Item -ItemType Directory -Force $Out, (Split-Path $cfg) | Out-Null
$had = Test-Path $cfg; if ($had) { Copy-Item $cfg "$Out\settings.backup" -Force }
"seconds=20`nfolder=$Out\clips`ncs2=true,kill,1,5,5`n" | Set-Content $cfg -Encoding ascii
Start-Process $Exe --recorder; Start-Sleep 10
$h = [W2]::FindWindowW('FastClipRecorder', [NullString]::Value)
[W2]::PostMessageW($h, 0x8003, 5, 0) | Out-Null; Start-Sleep 6   # its chime is the test sound for the next clip
[W2]::PostMessageW($h, 0x8003, 12, 0) | Out-Null; Start-Sleep 3
Start-Process $Exe --quit -Wait
$clip = Get-ChildItem "$Out\clips" -Recurse -Filter *.mp4 | Sort-Object Length -Descending | Select-Object -First 1
Start-Process $Exe --recorder; Start-Sleep 9
$token = Get-Content "$data\cs2-token.txt"
function Post($phase, $kills) {
  $b = '{"provider":{"appid":730,"steamid":"1"},"map":{"mode":"competitive","phase":"live","round":3},"round":{"phase":"' + $phase + '"},"player":{"steamid":"1","match_stats":{"kills":' + $kills + ',"assists":0,"deaths":0}},"auth":{"token":"' + $token + '"}}'
  (Invoke-WebRequest http://127.0.0.1:38473/ -Method Post -Body $b -UseBasicParsing -TimeoutSec 5).StatusCode
}
# Two kills in one round, and one in the next with FastClip closed right after it.
$codes = @(Post live 0; Post live 1; Start-Sleep 4; Post live 2; Start-Sleep 1; Post over 2; Start-Sleep 7; Post freezetime 2; Post live 2; Post live 3; Start-Sleep 2)
"game posts: $codes"
Start-Process $Exe --quit -Wait
$sh = New-Object -ComObject Shell.Application
$hl = @(Get-ChildItem "$Out\clips" -Recurse -Filter '*kill*.mp4')
"highlights: $($hl.Count), expected a double kill of about 14 s and a kill of about 7 s"
$hl | ForEach-Object { $f = $sh.Namespace($_.DirectoryName).ParseName($_.Name); "  $($_.Directory.Name)\$($_.Name): {0:N1} s" -f ($f.ExtendedProperty('System.Media.Duration') / 1e7) }
"clip: $($clip.Length) bytes"
Remove-Item "$data\self-test.txt" -ErrorAction SilentlyContinue
$p = Start-Process $Exe -ArgumentList '--self-test', "`"$($clip.FullName)`"" -PassThru
if (-not $p.WaitForExit(60000)) { 'TIMED OUT'; $p.Kill() }
"exit code $($p.ExitCode)"
Get-Content "$data\self-test.txt" -Encoding utf8
"-- log"; Get-Content "$data\log.txt" -Tail 12 -Encoding utf8
if ($had) { Copy-Item "$Out\settings.backup" $cfg -Force } else { Remove-Item $cfg }
Remove-Item "$Out" -Recurse -Force
"left running: $(@(Get-Process fastclip -ErrorAction SilentlyContinue).Count)"
if ($ran) { Start-Process $ran --recorder }
