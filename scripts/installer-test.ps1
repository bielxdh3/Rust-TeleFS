# Runs the real built installer on a throwaway CI machine that has no WinFsp. Never run on a real PC.
param(
    [Parameter(Mandatory = $true)] [string]$Installer,
    [Parameter(Mandatory = $true)] [ValidateSet('silent', 'interactive')] [string]$Mode,
    [int]$TimeoutSeconds = 300
)

$ErrorActionPreference = 'Stop'
if ($env:CI -ne 'true') { throw 'This installs software; it only runs in CI' }

function Get-WinFspDir {
    (Get-ItemProperty 'HKLM:\SOFTWARE\WOW6432Node\WinFsp' -ErrorAction SilentlyContinue).InstallDir
}
if (Get-WinFspDir) { throw 'WinFsp is already installed: this test proves nothing here' }

Add-Type @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
public static class Wizard {
    delegate bool EnumProc(IntPtr h, IntPtr l);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc p, IntPtr l);
    [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr h, EnumProc p, IntPtr l);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] static extern int GetDlgCtrlID(IntPtr h);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] static extern bool IsWindowEnabled(IntPtr h);
    [DllImport("user32.dll")] static extern IntPtr GetParent(IntPtr h);
    [DllImport("user32.dll")] static extern IntPtr SendMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);

    static string Text(IntPtr h) { var s = new StringBuilder(512); GetWindowText(h, s, 512); return s.ToString(); }
    static string Class(IntPtr h) { var s = new StringBuilder(64); GetClassName(h, s, 64); return s.ToString(); }

    // One user action per call: tick the write mode if asked, else press the default button.
    public static string Step(int pid) {
        var tops = new List<IntPtr>();
        EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p); if (p == pid && IsWindowVisible(h)) tops.Add(h); return true; }, IntPtr.Zero);
        foreach (var top in tops) {
            IntPtr radio = IntPtr.Zero, next = IntPtr.Zero;
            var seen = new List<string>();
            EnumChildWindows(top, (h, l) => {
                if (!IsWindowVisible(h)) return true;
                var text = Text(h);
                if (text.Length > 0) seen.Add(text.Length > 60 ? text.Substring(0, 60) : text);
                if (Class(h) != "Button" || !IsWindowEnabled(h)) return true;
                if (text.StartsWith("Save my SSD")) radio = h;
                if (GetDlgCtrlID(h) == 1 && GetParent(h) == top) next = h;
                return true;
            }, IntPtr.Zero);
            if (radio != IntPtr.Zero && SendMessage(radio, 0x00F0, IntPtr.Zero, IntPtr.Zero) == IntPtr.Zero) {
                PostMessage(radio, 0x00F5, IntPtr.Zero, IntPtr.Zero);
                return "choose write mode";
            }
            if (next != IntPtr.Zero) {
                PostMessage(top, 0x0111, (IntPtr)1, next);
                return "press [" + Text(next) + "] on: " + string.Join(" | ", seen);
            }
        }
        return "";
    }
}
'@

$startArgs = @{ FilePath = (Resolve-Path $Installer).Path; PassThru = $true }
if ($Mode -eq 'silent') { $startArgs.ArgumentList = '/S' }
$setup = Start-Process @startArgs
$null = $setup.Handle # keeps ExitCode readable after the exit

$msiexec = [System.Collections.Generic.HashSet[string]]::new()
$clock = [System.Diagnostics.Stopwatch]::StartNew()
$nextStep = 0
while (-not $setup.HasExited -and $clock.Elapsed.TotalSeconds -lt $TimeoutSeconds) {
    foreach ($process in Get-CimInstance Win32_Process -Filter "Name = 'msiexec.exe'") {
        if ($process.CommandLine -and $msiexec.Add($process.CommandLine)) { Write-Host "msiexec: $($process.CommandLine)" }
    }
    if ($Mode -eq 'interactive' -and $clock.Elapsed.TotalSeconds -ge $nextStep) {
        $action = [Wizard]::Step($setup.Id)
        if ($action) { Write-Host "wizard: $action" }
        $nextStep = $clock.Elapsed.TotalSeconds + 2
    }
    Start-Sleep -Milliseconds 200
}

$failures = @()
if (-not $setup.HasExited) {
    $failures += "the installer was still running after $TimeoutSeconds s"
    Get-CimInstance Win32_Process -Filter "ParentProcessId = $($setup.Id)" |
        ForEach-Object { Write-Host "installer child: $($_.CommandLine)" }
    taskkill /PID $setup.Id /T /F | Out-Host
} elseif ($setup.ExitCode -ne 0) {
    $failures += "the installer exited with code $($setup.ExitCode)"
}

$wanted = '(?i)msiexec\.exe"?\s+/i\s+"[^"]+\\winfsp\.msi"\s+/qn\s+/norestart'
if (-not ($msiexec | Where-Object { $_ -match $wanted })) { $failures += 'msiexec never ran with the WinFsp install arguments' }

$winfsp = Get-WinFspDir
if (-not $winfsp -or -not (Test-Path (Join-Path $winfsp 'bin\winfsp-x64.dll'))) { $failures += 'WinFsp is not installed' }

$app = Join-Path $env:LOCALAPPDATA 'Programs\TeleFS'
foreach ($file in 'telefs.exe', 'telefs-agent.exe', 'telefs-fs-host.exe', 'Uninstall.exe') {
    if (-not (Test-Path (Join-Path $app $file))) { $failures += "TeleFS file missing: $file" }
}
$entry = Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS' -ErrorAction SilentlyContinue
if ($entry.InstallLocation -ne $app) { $failures += 'TeleFS uninstall entry missing' }

# The finish page's ticked boxes: a desktop icon, and the app opened. A silent install adds the icon too.
$desktop = Join-Path ([Environment]::GetFolderPath('Desktop')) 'TeleFS.lnk'
if (-not (Test-Path $desktop)) { $failures += 'desktop icon missing' }

# The finish page opens the app.
Get-Process telefs, telefs-agent, telefs-fs-host -ErrorAction SilentlyContinue | Stop-Process -Force

if ($failures) { throw ("$Mode install failed:`n - " + ($failures -join "`n - ")) }
Write-Host ("$Mode install passed in {0:N0} s" -f $clock.Elapsed.TotalSeconds)
