$ErrorActionPreference = 'Stop'
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class WNew {
  [DllImport("user32.dll")] public static extern void keybd_event(byte bVk, byte bScan, uint dwFlags, UIntPtr dwExtraInfo);
  [DllImport("user32.dll")] public static extern void mouse_event(uint dwFlags, int dx, int dy, uint dwData, UIntPtr dwExtraInfo);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int X, int Y);
}
"@
Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms
function Shot($path) {
  $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $bmp = New-Object System.Drawing.Bitmap($b.Width, $b.Height)
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen(0, 0, 0, 0, $b.Size)
  $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
  $g.Dispose()
  $bmp.Dispose()
}
$tmp = $env:TEMP

Start-Sleep -Milliseconds 900
[WNew]::keybd_event(0x12, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 60
[WNew]::keybd_event(0x53, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 80
[WNew]::keybd_event(0x53, 0, 2, [UIntPtr]::Zero)
[WNew]::keybd_event(0x12, 0, 2, [UIntPtr]::Zero)
Start-Sleep -Milliseconds 1800
[WNew]::SetCursorPos(300, 250) | Out-Null; Start-Sleep -Milliseconds 150
[WNew]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 120
for ($i = 0; $i -lt 20; $i++) {
  [WNew]::mouse_event(1, 35, 22, 0, [UIntPtr]::Zero)
  Start-Sleep -Milliseconds 25
  if ($i -eq 8)  { Shot (Join-Path $tmp 'glide1.png') }
  if ($i -eq 15) { Shot (Join-Path $tmp 'glide2.png') }
}
Start-Sleep -Milliseconds 150
[WNew]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
Start-Sleep -Seconds 8
Shot (Join-Path $tmp 'glide3-popup.png')
[WNew]::SetCursorPos(700, 500) | Out-Null; Start-Sleep -Milliseconds 200
[WNew]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 60
[WNew]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
Start-Sleep -Milliseconds 1000
Shot (Join-Path $tmp 'glide4-closed.png')

# Phantom check: a bare "s" (no Alt) must never start a flow. Three taps.
Start-Sleep -Milliseconds 300
for ($i = 0; $i -lt 3; $i++) {
  [WNew]::keybd_event(0x53, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 40
  [WNew]::keybd_event(0x53, 0, 2, [UIntPtr]::Zero); Start-Sleep -Milliseconds 120
}
Start-Sleep -Milliseconds 1200
Shot (Join-Path $tmp 'glide5-bare-s.png')

Get-Content (Join-Path $tmp 'ai-translate-debug.log') -Tail 40 |
  Select-String -Pattern 'shot grab|shot region|shot png|shot api|popup shown|popup closed' |
  Select-Object -Last 8 | ForEach-Object { $_.Line }
Write-Output 'GLIDE TEST DONE'
