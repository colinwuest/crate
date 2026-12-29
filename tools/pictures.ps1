# Takes the pictures in docs/images, of the real window with its frame, showing the
# invented evening of crates/client/examples/scene.rs.
# usage: cargo build -p acre-client --example scene
#        tools/pictures.ps1 <scene.exe> [folder]
param([Parameter(Mandatory)][string]$Scene, [string]$Folder)
$ErrorActionPreference = 'Stop'
if (-not $Folder) { $Folder = "$PSScriptRoot\..\docs\images" }
$Folder = (Resolve-Path $Folder).Path
Add-Type -AssemblyName System.Drawing, System.Windows.Forms
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class Win {
    public struct Box { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr w);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr w, out Box b);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr w, IntPtr dc, uint how);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr w, IntPtr after, int x, int y, int width, int height, uint how);
    [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr w, int what, out Box b, int size);
    [DllImport("dwmapi.dll")] public static extern int DwmSetWindowAttribute(IntPtr w, int what, ref int value, int size);
    [DllImport("user32.dll")] public static extern IntPtr SendMessage(IntPtr w, uint message, IntPtr a, IntPtr b);
}
'@
[void][Win]::SetProcessDPIAware()

function Save-Window($window, $file) {
    $all = New-Object Win+Box; $seen = New-Object Win+Box
    [void][Win]::GetWindowRect($window, [ref]$all)
    # Around what one sees there is an invisible edge for resizing.
    [void][Win]::DwmGetWindowAttribute($window, 9, [ref]$seen, 16)
    $whole = New-Object Drawing.Bitmap ($all.Right - $all.Left), ($all.Bottom - $all.Top)
    $g = [Drawing.Graphics]::FromImage($whole)
    $dc = $g.GetHdc(); [void][Win]::PrintWindow($window, $dc, 2); $g.ReleaseHdc($dc); $g.Dispose()

    $w = $seen.Right - $seen.Left; $h = $seen.Bottom - $seen.Top
    $picture = New-Object Drawing.Bitmap $w, $h
    $g = [Drawing.Graphics]::FromImage($picture)
    $g.SmoothingMode = 'AntiAlias'
    # Rounded as Windows 11 does it, which is not part of what a window draws.
    $d = 16 * [Win]::GetDpiForWindow($window) / 96
    $shape = New-Object Drawing.Drawing2D.GraphicsPath
    $shape.AddArc(0.5, 0.5, $d, $d, 180, 90); $shape.AddArc($w - $d - 1.5, 0.5, $d, $d, 270, 90)
    $shape.AddArc($w - $d - 1.5, $h - $d - 1.5, $d, $d, 0, 90); $shape.AddArc(0.5, $h - $d - 1.5, $d, $d, 90, 90)
    $shape.CloseFigure()
    $brush = New-Object Drawing.TextureBrush $whole
    $brush.TranslateTransform($all.Left - $seen.Left, $all.Top - $seen.Top)
    $g.FillPath($brush, $shape)
    $g.DrawPath((New-Object Drawing.Pen ([Drawing.Color]::FromArgb(110, 128, 128, 128))), $shape)
    $g.Dispose()
    $picture.Save($file)
    "$file ${w}x$h"
}

# One at a time, as only the window in front has a frame at its best.
foreach ($p in ('main', 'light', 'in-game'), ('main', 'dark', 'in-game-dark'), ('wide', 'dark', 'chat'), ('login', 'light', 'connect'), ('settings', 'light', 'settings'), ('ban', 'light', 'ban')) {
    $process = Start-Process $Scene $p[0], $p[1] -PassThru -NoNewWindow
    do { Start-Sleep -Milliseconds 200; $process.Refresh() } while ($process.MainWindowTitle -notlike 'CRATE*' -and -not $process.HasExited)
    $window = $process.MainWindowHandle
    # Away from the pointer, which would make it explain what it is on.
    $screen = [Windows.Forms.Screen]::PrimaryScreen.WorkingArea
    $left = $screen.Left + 40
    if ([Windows.Forms.Cursor]::Position.X -lt $screen.Left + $screen.Width / 2) { $left += $screen.Width / 2 }
    [void][Win]::SetWindowPos($window, 0, $left, $screen.Top + 40, 0, 0, 0x15)
    Start-Sleep 3
    # Windows colours a frame only when it next draws it.
    $dark = [int]($p[1] -eq 'dark')
    [void][Win]::DwmSetWindowAttribute($window, 20, [ref]$dark, 4)
    [void][Win]::SendMessage($window, 0x86, 0, 0); [void][Win]::SendMessage($window, 0x86, 1, 0)
    Start-Sleep -Milliseconds 400
    Save-Window $window "$Folder\$($p[2]).png"
    Stop-Process -Id $process.Id
}
# This one has no frame.
Start-Process $Scene 'setup', 'light', "$Folder\setup.png" -Wait
