$ErrorActionPreference = 'Stop'
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class WE2E {
  [DllImport("user32.dll")] public static extern void keybd_event(byte bVk, byte bScan, uint dwFlags, UIntPtr dwExtraInfo);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool BringWindowToTop(IntPtr hWnd);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, IntPtr pid);
  [DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
  [DllImport("user32.dll")] public static extern bool AttachThreadInput(uint idAttach, uint idAttachTo, bool fAttach);
}
"@
Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms

# ASCII-only source: the Russian phrase is built from code points so the
# script survives PowerShell 5.1 reading it as ANSI.
$cp = 0x043F,0x0440,0x0438,0x0432,0x0435,0x0442,0x0020,0x043A,0x0430,0x043A,0x0020,
      0x0434,0x0435,0x043B,0x0430,0x0020,0x043C,0x043E,0x0439,0x0020,0x0434,0x0440,0x0443,0x0433
$src = -join ($cp | ForEach-Object { [char]$_ })

function Shot($path) {
  $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $bmp = New-Object System.Drawing.Bitmap($b.Width, $b.Height)
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen(0, 0, 0, 0, $b.Size)
  $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
  $g.Dispose()
  $bmp.Dispose()
}

$form = New-Object System.Windows.Forms.Form
$form.Text = 'E2E field'
$form.Width = 720
$form.Height = 220
$form.TopMost = $true
$tb = New-Object System.Windows.Forms.TextBox
$tb.Multiline = $true
$tb.Dock = 'Fill'
$tb.Font = New-Object System.Drawing.Font('Consolas', 16)
$tb.Text = $src
$form.Controls.Add($tb)
$form.Show()
$form.Activate()
$tb.Focus() | Out-Null
$tb.SelectAll()

# Some launchers steal the foreground; only inject once the field really owns it.
$ok = $false
$deadline = [DateTime]::Now.AddSeconds(6)
while ([DateTime]::Now -lt $deadline) {
  [System.Windows.Forms.Application]::DoEvents()
  [WE2E]::BringWindowToTop($form.Handle) | Out-Null
  # Background processes are denied SetForegroundWindow unless they share the
  # input queue with the current foreground thread.
  $fg = [WE2E]::GetForegroundWindow()
  $fgThread = [WE2E]::GetWindowThreadProcessId($fg, [IntPtr]::Zero)
  $me = [WE2E]::GetCurrentThreadId()
  if ($fgThread -ne $me) { [WE2E]::AttachThreadInput($me, $fgThread, $true) | Out-Null }
  [WE2E]::keybd_event(0x12, 0, 0, [UIntPtr]::Zero)
  [WE2E]::keybd_event(0x12, 0, 2, [UIntPtr]::Zero)
  [WE2E]::SetForegroundWindow($form.Handle) | Out-Null
  if ($fgThread -ne $me) { [WE2E]::AttachThreadInput($me, $fgThread, $false) | Out-Null }
  $tb.SelectAll()
  if ([WE2E]::GetForegroundWindow() -eq $form.Handle) { $ok = $true; break }
  Start-Sleep -Milliseconds 200
}
if (-not $ok) { Write-Output 'FG-FAIL'; $form.Close(); exit 1 }
Write-Output 'fg ok'

[WE2E]::keybd_event(0x12, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 60
[WE2E]::keybd_event(0x45, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 90
[WE2E]::keybd_event(0x45, 0, 2, [UIntPtr]::Zero)
[WE2E]::keybd_event(0x12, 0, 2, [UIntPtr]::Zero)

$found = $false
$deadline = [DateTime]::Now.AddSeconds(15)
while ([DateTime]::Now -lt $deadline) {
  [System.Windows.Forms.Application]::DoEvents()
  if (Get-Content "$env:TEMP\ai-translate-debug.log" -Tail 40 -ErrorAction SilentlyContinue |
      Select-String -Quiet 'popup shown') { $found = $true; break }
  Start-Sleep -Milliseconds 200
}
Start-Sleep -Milliseconds 400

# Crop around the cursor; this process is DPI-unaware so its cursor and the
# captured bitmap are in the same (logical) space.
$pos = [System.Windows.Forms.Cursor]::Position
$b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$w = 900; $h = 240
$x = [Math]::Max(0, [Math]::Min($pos.X - 100, $b.Width - $w))
$y = [Math]::Max(0, [Math]::Min($pos.Y - 20, $b.Height - $h))
$bmp = New-Object System.Drawing.Bitmap($w, $h)
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($x, $y, 0, 0, (New-Object System.Drawing.Size($w, $h)))
$g.Dispose()
$bmp.Save((Join-Path $env:TEMP 'e2e-card.png'), [System.Drawing.Imaging.ImageFormat]::Png)
$bmp.Dispose()

Write-Output ('card_found=' + $found)
$clip = [System.Windows.Forms.Clipboard]::GetText()
if ($clip.Length -gt 0) {
  $hex = (($clip.ToCharArray() | ForEach-Object { '{0:X4}' -f [int]$_ }) -join ' ')
  Write-Output ('CLIP[len=' + $clip.Length + '] ' + $hex)
} else { Write-Output 'CLIP empty' }
$form.Close()
Write-Output 'E2E DONE'
