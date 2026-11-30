$ErrorActionPreference = 'Stop'
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class WCancel {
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

Start-Sleep -Milliseconds 800
[WCancel]::keybd_event(0x12, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 60
[WCancel]::keybd_event(0x53, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 80
[WCancel]::keybd_event(0x53, 0, 2, [UIntPtr]::Zero)
[WCancel]::keybd_event(0x12, 0, 2, [UIntPtr]::Zero)
Start-Sleep -Milliseconds 1700
[WCancel]::SetCursorPos(300, 250) | Out-Null; Start-Sleep -Milliseconds 150
[WCancel]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 100
for ($i = 0; $i -lt 12; $i++) {
  [WCancel]::mouse_event(1, 40, 20, 0, [UIntPtr]::Zero)
  Start-Sleep -Milliseconds 60
}
# hold still, capture, then cancel with RMB (no API call)
Start-Sleep -Milliseconds 400
Shot (Join-Path $tmp 'cancel1.png')
[WCancel]::mouse_event(8, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 60
[WCancel]::mouse_event(16, 0, 0, 0, [UIntPtr]::Zero)
Start-Sleep -Milliseconds 800
Shot (Join-Path $tmp 'cancel2.png')

Get-Content (Join-Path $tmp 'ai-translate-debug.log') -Tail 60 |
  Select-String -Pattern 'sel move|sel paint|shot grab|shot region' |
  Select-Object -Last 40 | ForEach-Object { $_.Line }
Write-Output 'CANCEL TEST DONE'
