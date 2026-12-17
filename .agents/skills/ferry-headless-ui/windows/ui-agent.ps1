# Drives a test Ferry on a Windows desktop for UI checks (see ../SKILL.md, "On a Windows desktop").
#
# Run it in the logged-on desktop session (a scheduled task with /IT does that from SSH). It
# starts the debug build of Ferry named by -Ferry with its own data profile and no network, and
# carries out the commands dropped into <Dir>\cmd\*.txt (one per line), writing what each
# answered to <Dir>\out\<same name>.txt:
#
#   info                 screen size, DPI, which program is in front
#   launch [ARGS]        start Ferry (profile -Profile, proxies pointing nowhere)
#   win                  the window's position, size and title
#   place X Y W H        move and size the window, and keep it above other windows
#   shot NAME            screenshot of the window only, to out\NAME.png
#   move X Y             move the mouse; X Y are pixels from the window's top left corner
#   click X Y            click there
#   text TEXT            type TEXT
#   key NAME[+NAME...]   press keys: enter esc tab back up down left right ctrl shift alt f4, a-z
#   front                whether Ferry is the window in front
#   snap                 remember which windows are open
#   newwin [close]       the windows opened since "snap" (what a click in Ferry opened); close them
#   wait MS
#   kill                 stop Ferry
#   quit                 stop Ferry and end
#
# Clicks and keys go only to the Ferry it started: a click is refused when another window is at
# that point, typing when another window is in front. It ends by itself after 40 minutes without
# a command.
param(
    [Parameter(Mandatory = $true)][string]$Ferry,
    [string]$Dir,
    [string]$Profile = 'uitest'
)
$ErrorActionPreference = 'Stop'
# The folder this script is in, unless -Dir names another. (Windows PowerShell does not know
# $PSScriptRoot yet where parameter defaults are worked out.)
if (-not $Dir) { $Dir = $PSScriptRoot }
if (-not $Dir -or -not (Test-Path -LiteralPath $Dir -PathType Container)) { throw "no such folder: '$Dir'" }
$Dir = (Resolve-Path -LiteralPath $Dir).Path
if (-not (Test-Path -LiteralPath $Ferry -PathType Leaf)) { throw "no such file: '$Ferry'" }
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class W {
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L; public int T; public int R; public int B; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X; public int Y; }
    [StructLayout(LayoutKind.Sequential)] public struct KEYBDINPUT { public ushort wVk; public ushort wScan; public uint dwFlags; public uint time; public IntPtr dwExtraInfo; }
    [StructLayout(LayoutKind.Sequential)] public struct MOUSEINPUT { public int dx; public int dy; public uint mouseData; public uint dwFlags; public uint time; public IntPtr dwExtraInfo; }
    [StructLayout(LayoutKind.Explicit)] public struct INPUTUNION { [FieldOffset(0)] public MOUSEINPUT mi; [FieldOffset(0)] public KEYBDINPUT ki; }
    [StructLayout(LayoutKind.Sequential)] public struct INPUT { public uint type; public INPUTUNION u; }
    public delegate bool EnumProc(IntPtr h, IntPtr l);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(POINT p);
    [DllImport("user32.dll")] public static extern IntPtr GetAncestor(IntPtr h, uint flags);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, System.Text.StringBuilder s, int n);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
    [DllImport("user32.dll", SetLastError = true)] public static extern uint SendInput(uint n, INPUT[] inputs, int size);
    static void Send(INPUT[] a) { SendInput((uint)a.Length, a, Marshal.SizeOf(typeof(INPUT))); }
    public static System.Collections.Generic.List<IntPtr> Visible() {
        var list = new System.Collections.Generic.List<IntPtr>();
        EnumWindows(delegate(IntPtr h, IntPtr l) { if (IsWindowVisible(h)) list.Add(h); return true; }, IntPtr.Zero);
        return list;
    }
    public static string Title(IntPtr h) { var s = new System.Text.StringBuilder(512); GetWindowText(h, s, 512); return s.ToString(); }
    public static uint PidOf(IntPtr h) { uint pid; GetWindowThreadProcessId(h, out pid); return pid; }
    public static uint PidAt(int x, int y) { POINT p; p.X = x; p.Y = y; return PidOf(GetAncestor(WindowFromPoint(p), 2)); }
    // Characters go as Unicode input, which an input method that is switched on leaves alone.
    public static void TypeText(string s) {
        foreach (char c in s) {
            INPUT[] a = new INPUT[2];
            a[0].type = 1; a[0].u.ki.wScan = c; a[0].u.ki.dwFlags = 0x0004;
            a[1].type = 1; a[1].u.ki.wScan = c; a[1].u.ki.dwFlags = 0x0004 | 0x0002;
            Send(a);
            System.Threading.Thread.Sleep(12);
        }
    }
    public static void KeyDown(ushort vk) { INPUT[] a = new INPUT[1]; a[0].type = 1; a[0].u.ki.wVk = vk; Send(a); }
    public static void KeyUp(ushort vk) { INPUT[] a = new INPUT[1]; a[0].type = 1; a[0].u.ki.wVk = vk; a[0].u.ki.dwFlags = 0x0002; Send(a); }
    public static void Mouse(uint flags) { INPUT[] a = new INPUT[1]; a[0].type = 0; a[0].u.mi.dwFlags = flags; Send(a); }
    public static void Nudge() { INPUT[] a = new INPUT[1]; a[0].type = 0; a[0].u.mi.dx = 1; a[0].u.mi.dwFlags = 0x0001; Send(a); }
}
"@
# Positions are real pixels, whatever the display's scaling.
[W]::SetProcessDPIAware() | Out-Null

$cmdDir = Join-Path $Dir 'cmd'
$outDir = Join-Path $Dir 'out'
New-Item -ItemType Directory -Force $cmdDir, $outDir | Out-Null
# From here on a command that fails is answered with its error, and the next one is read.
$ErrorActionPreference = 'Continue'
# The Ferry it started. (Not named $ferry: that is the -Ferry parameter, names ignore case.)
$script:app = $null
$script:snapshot = @()
$keys = @{ enter = 0x0D; esc = 0x1B; tab = 0x09; back = 0x08; up = 0x26; down = 0x28; left = 0x25; right = 0x27; ctrl = 0x11; shift = 0x10; alt = 0x12; f4 = 0x73 }
foreach ($letter in [char[]]'abcdefghijklmnopqrstuvwxyz') { $keys["$letter"] = [int][char]::ToUpper($letter) }

function Hwnd {
    if (-not $script:app) { return [IntPtr]::Zero }
    $script:app.Refresh()
    if ($script:app.HasExited) { return [IntPtr]::Zero }
    return $script:app.MainWindowHandle
}
function Rect {
    $r = New-Object W+RECT
    [W]::GetWindowRect((Hwnd), [ref]$r) | Out-Null
    return $r
}
function FerryIsInFront {
    if (-not $script:app) { return $false }
    return ([W]::PidOf([W]::GetForegroundWindow()) -eq $script:app.Id)
}
function FerryIsAt([int]$x, [int]$y) {
    if (-not $script:app) { return $false }
    return ([W]::PidAt($x, $y) -eq $script:app.Id)
}
# Ferry's crash-recovery helper goes first: it would take a killed Ferry for a crashed one and
# start another. The shells of Ferry's tabs outlive it on Windows, with what runs in them.
function StopFerry {
    if (-not $script:app) { return }
    $id = $script:app.Id
    $children = Get-CimInstance Win32_Process -Filter "ParentProcessId=$id"
    $children | Where-Object { $_.Name -eq 'ferry.exe' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
    if (-not $script:app.HasExited) { $script:app.Kill() }
    $children | Where-Object { $_.Name -ne 'ferry.exe' } | ForEach-Object { taskkill /PID $_.ProcessId /T /F 2>&1 | Out-Null }
}
function Run([string]$line) {
    $parts = $line.Trim().Split(' ', 2)
    $verb = $parts[0]
    $rest = if ($parts.Length -gt 1) { $parts[1] } else { '' }
    switch ($verb) {
        'info' {
            $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
            $g = [System.Drawing.Graphics]::FromHwnd([IntPtr]::Zero); $dpi = $g.DpiX; $g.Dispose()
            $front = (Get-Process -Id ([W]::PidOf([W]::GetForegroundWindow())) -ErrorAction SilentlyContinue).ProcessName
            return "screen=$($b.Width)x$($b.Height) dpi=$dpi in-front=$front"
        }
        'launch' {
            $psi = New-Object System.Diagnostics.ProcessStartInfo $Ferry
            $psi.UseShellExecute = $false
            $psi.WorkingDirectory = $env:USERPROFILE
            # Its own settings, data and login (debug builds only), and no way out to the network.
            $psi.EnvironmentVariables['WARP_DATA_PROFILE'] = $Profile
            foreach ($name in 'HTTPS_PROXY', 'HTTP_PROXY', 'ALL_PROXY', 'https_proxy', 'http_proxy', 'all_proxy') {
                $psi.EnvironmentVariables[$name] = 'http://127.0.0.1:9'
            }
            $psi.EnvironmentVariables.Remove('NO_PROXY')
            $psi.EnvironmentVariables['FERRY_REMOTE_TRACE'] = (Join-Path $Dir 'trace.txt')
            if ($rest) { $psi.Arguments = $rest }
            $script:app = [System.Diagnostics.Process]::Start($psi)
            return "started pid=$($script:app.Id)"
        }
        'win' {
            $h = Hwnd
            if ($h -eq [IntPtr]::Zero) { return 'no window' }
            $r = Rect
            return "rect=$($r.L),$($r.T),$($r.R),$($r.B) size=$($r.R - $r.L)x$($r.B - $r.T) dpi=$([W]::GetDpiForWindow($h)) title=$($script:app.MainWindowTitle)"
        }
        'place' {
            $a = $rest.Split(' ') | ForEach-Object { [int]$_ }
            # Above other windows, so that nothing else on the desktop gets into the screenshots.
            [W]::SetWindowPos((Hwnd), [IntPtr](-1), $a[0], $a[1], $a[2], $a[3], 0x0040) | Out-Null
            [W]::SetForegroundWindow((Hwnd)) | Out-Null
            return 'placed'
        }
        'shot' {
            $r = Rect
            $w = $r.R - $r.L; $h = $r.B - $r.T
            if ($w -le 0 -or $h -le 0) { return 'no window' }
            $bmp = New-Object System.Drawing.Bitmap $w, $h
            $g = [System.Drawing.Graphics]::FromImage($bmp)
            $g.CopyFromScreen($r.L, $r.T, 0, 0, $bmp.Size)
            $g.Dispose()
            $path = Join-Path $outDir "$rest.png"
            $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
            $bmp.Dispose()
            return "saved ${w}x$h"
        }
        'move' {
            $a = $rest.Split(' ') | ForEach-Object { [int]$_ }
            $r = Rect
            if (-not (FerryIsAt ($r.L + $a[0]) ($r.T + $a[1]))) { return 'refused: another window is there' }
            [W]::SetCursorPos($r.L + $a[0], $r.T + $a[1]) | Out-Null
            # So that the window gets a mouse-move event.
            [W]::Nudge()
            return 'moved'
        }
        'click' {
            $a = $rest.Split(' ') | ForEach-Object { [int]$_ }
            $r = Rect
            if (-not (FerryIsAt ($r.L + $a[0]) ($r.T + $a[1]))) { return 'refused: another window is there' }
            [W]::SetCursorPos($r.L + $a[0], $r.T + $a[1]) | Out-Null
            Start-Sleep -Milliseconds 120
            [W]::Mouse(0x0002); Start-Sleep -Milliseconds 60; [W]::Mouse(0x0004)
            return 'clicked'
        }
        'text' {
            if (-not (FerryIsInFront)) { return 'refused: Ferry is not in front' }
            [W]::TypeText($rest)
            return 'typed'
        }
        'key' {
            if (-not (FerryIsInFront)) { return 'refused: Ferry is not in front' }
            $codes = $rest.ToLower().Split('+') | ForEach-Object { if ($keys.ContainsKey($_)) { [uint16]$keys[$_] } else { throw "unknown key $_" } }
            $codes = @($codes)
            foreach ($code in $codes) { [W]::KeyDown($code); Start-Sleep -Milliseconds 30 }
            [array]::Reverse($codes)
            foreach ($code in $codes) { [W]::KeyUp($code); Start-Sleep -Milliseconds 30 }
            return 'pressed'
        }
        'front' { return "ferry in front: $(FerryIsInFront)" }
        'snap' { $script:snapshot = [W]::Visible(); return "windows: $($script:snapshot.Count)" }
        'newwin' {
            $new = [W]::Visible() | Where-Object { $script:snapshot -notcontains $_ -and [W]::PidOf($_) -ne $script:app.Id -and [W]::Title($_) }
            $lines = $new | ForEach-Object { "$((Get-Process -Id ([W]::PidOf($_)) -ErrorAction SilentlyContinue).ProcessName) | $([W]::Title($_))" }
            if ($rest -eq 'close') { $new | ForEach-Object { [W]::PostMessage($_, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null } }
            return "new windows: $($lines -join ' ;; ')"
        }
        'wait' { Start-Sleep -Milliseconds ([int]$rest); return 'waited' }
        'kill' {
            if (-not $script:app -or $script:app.HasExited) { return 'not running' }
            StopFerry
            return 'stopped'
        }
        'quit' { return 'bye' }
        default { return "unknown command $verb" }
    }
}

$idleSince = Get-Date
$quit = $false
while (-not $quit) {
    $files = Get-ChildItem -LiteralPath $cmdDir -Filter '*.txt' | Sort-Object Name
    if (-not $files) {
        if (((Get-Date) - $idleSince).TotalMinutes -gt 40) { break }
        Start-Sleep -Milliseconds 200
        continue
    }
    $idleSince = Get-Date
    foreach ($file in $files) {
        $results = @()
        foreach ($line in [System.IO.File]::ReadAllLines($file.FullName, [System.Text.Encoding]::UTF8)) {
            if (-not $line.Trim()) { continue }
            try { $result = Run $line } catch { $result = "error: $_" }
            $results += "$($line.Split(' ')[0]): $result"
            if ($line.Trim() -eq 'quit') { $quit = $true }
        }
        # Written whole, then renamed: the other side never reads half an answer.
        $tmp = Join-Path $outDir ($file.BaseName + '.tmp')
        [System.IO.File]::WriteAllLines($tmp, $results, (New-Object System.Text.UTF8Encoding $false))
        Move-Item $tmp (Join-Path $outDir ($file.BaseName + '.txt')) -Force
        Remove-Item $file.FullName -Force
    }
}
if ($script:app -and -not $script:app.HasExited) { StopFerry }
