# Idle RAM of one app at its first-run screen. Runs only on a throwaway CI runner.
param(
    [Parameter(Mandatory)][ValidateSet('telefs', 'telegramdrive', 'tele2drive')][string]$App,
    [Parameter(Mandatory)][int]$Run,
    [int]$WaitSeconds = 300
)
$ErrorActionPreference = 'Stop'
if (-not $env:GITHUB_ACTIONS) { throw 'This script installs third-party programs: run it only on a CI runner.' }
. "$PSScriptRoot\tree.ps1"

$apps = @{
    telefs        = @{ repo = 'bielxdh3/Rust-TeleFS'; tag = 'v1.0.1'; asset = 'TeleFS-Setup-x64-1.0.1-unsigned.exe'; sha256 = '821cafbd95d64eb260d166f351c9e8d8a391f228c850fa3afd4eb26cf6c0b6ca' }
    telegramdrive = @{ repo = 'caamer20/Telegram-Drive'; tag = 'v4.7.2'; asset = 'Telegram.Drive_4.7.2_x64-setup.exe'; sha256 = 'a23da12624b430f7d5aea3c809946b726e7b11bfa4c77d3d54b236806caceb5e' }
    tele2drive    = @{ repo = 'dimzfrantic/Tele2Drive'; tag = 'v0.11.3'; asset = 'Tele2Drive-Public-Setup.exe'; sha256 = 'f4ab9bec6e609ecaf3982e96503cdef89e67a65f811e019662e543ad68b83f64' }
}
$a = $apps[$App]
$out = New-Item -ItemType Directory -Force "rambench-out"
$summary = [ordered]@{ app = $App; version = $a.tag; run = $Run; asset = $a.asset; sha256 = ''; status = ''
    windows = ''; new_services = ''; processes = ''; private_ws_bytes = ''; private_bytes = '' }
function Save-Summary($status) {
    $summary.status = $status
    [pscustomobject]$summary | Export-Csv "$out\summary-$App-$Run.csv" -NoTypeInformation
    Write-Host ($summary | Out-String)
}

$setup = Join-Path $env:RUNNER_TEMP $a.asset
Invoke-WebRequest "https://github.com/$($a.repo)/releases/download/$($a.tag)/$($a.asset)" -OutFile $setup
$summary.sha256 = (Get-FileHash $setup -Algorithm SHA256).Hash.ToLower()
if ($summary.sha256 -ne $a.sha256) { throw "SHA256 mismatch: $($summary.sha256)" }

Add-Type @'
using System; using System.Collections.Generic; using System.Runtime.InteropServices; using System.Text;
public static class Win {
    delegate bool Callback(IntPtr h, IntPtr l);
    [StructLayout(LayoutKind.Sequential)] struct Rect { public int L, T, R, B; }
    [DllImport("user32.dll")] static extern bool EnumWindows(Callback c, IntPtr l);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out Rect r);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr p, Callback c, IntPtr l);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr SendMessageTimeout(IntPtr h, uint msg, IntPtr w, StringBuilder s, uint flags, uint ms, out IntPtr r);
    static string Text(IntPtr h) {
        var s = new StringBuilder(2048); IntPtr r;
        SendMessageTimeout(h, 0x000D, (IntPtr)s.Capacity, s, 2, 1000, out r); // WM_GETTEXT
        return s.ToString();
    }
    // Every visible window with the text of its controls: what a stuck installer is asking.
    public static List<string> Dump() {
        var list = new List<string>();
        EnumWindows((h, l) => {
            if (!IsWindowVisible(h)) return true;
            uint pid; GetWindowThreadProcessId(h, out pid);
            var texts = new List<string> { Text(h) };
            EnumChildWindows(h, (c, x) => { var t = Text(c); if (t.Length > 0) texts.Add(t); return true; }, IntPtr.Zero);
            list.Add(pid + "|" + string.Join(" / ", texts));
            return true;
        }, IntPtr.Zero);
        return list;
    }
    public static List<string> Visible() {
        var list = new List<string>();
        EnumWindows((h, l) => {
            Rect r; uint pid; var s = new StringBuilder(256);
            if (!IsWindowVisible(h) || !GetWindowRect(h, out r) || r.R - r.L < 200 || r.B - r.T < 150) return true;
            GetWindowThreadProcessId(h, out pid); GetWindowText(h, s, 256);
            list.Add(pid + "|" + (r.R - r.L) + "x" + (r.B - r.T) + "|" + s);
            return true;
        }, IntPtr.Zero);
        return list;
    }
}
'@

Add-Type -AssemblyName System.Windows.Forms, System.Drawing
function Save-Screen($name) {
    try {
        $b = [Windows.Forms.SystemInformation]::VirtualScreen
        $bmp = New-Object Drawing.Bitmap $b.Width, $b.Height
        [Drawing.Graphics]::FromImage($bmp).CopyFromScreen($b.Location, [Drawing.Point]::Empty, $b.Size)
        $bmp.Save("$((Get-Item $out).FullName)\$name-$App-$Run.png")
    } catch { Write-Warning "no screenshot: $_" }
}

# The installed program is whatever the new Start menu shortcut points to.
$menus = [Environment]::GetFolderPath('Programs'), [Environment]::GetFolderPath('CommonPrograms')
$before = @(Get-ChildItem $menus -Recurse -Filter *.lnk | ForEach-Object FullName)
# Services registered from here on belong to the install: counted the same way for every app.
$servicesBefore = @(Get-CimInstance Win32_Service | ForEach-Object Name)

# TeleFS 1.0.1 hangs when it has to install WinFsp itself (hidden msiexec started with no arguments),
# so install the exact MSI the release pins; its setup then skips that step.
if ($App -eq 'telefs') {
    $msi = Join-Path $env:RUNNER_TEMP 'winfsp-2.1.25156.msi'
    Invoke-WebRequest 'https://github.com/winfsp/winfsp/releases/download/v2.1/winfsp-2.1.25156.msi' -OutFile $msi
    if ((Get-FileHash $msi -Algorithm SHA256).Hash -ne '073A70E00F77423E34BED98B86E600DEF93393BA5822204FAC57A29324DB9F7A') { throw 'WinFsp SHA256 mismatch' }
    $m = Start-Process msiexec.exe -ArgumentList '/i', "`"$msi`"", '/qn', '/norestart' -PassThru -Wait
    if ($m.ExitCode -notin 0, 3010) { throw "WinFsp MSI failed with exit code $($m.ExitCode)" }
}

$installer = Start-Process $setup -ArgumentList '/S' -PassThru
$null = $installer.Handle
if (-not $installer.WaitForExit(240000)) {
    $stuck = @{ $installer.Id = $installer.StartTime.AddSeconds(-1) }
    $all = Get-CimInstance Win32_Process
    Update-Tree $stuck $all "$env:RUNNER_TEMP\no-install-dir"
    $report = @('--- installer processes')
    $report += $all | Where-Object { $stuck.ContainsKey([int]$_.ProcessId) } | ForEach-Object { "$($_.ProcessId) <- $($_.ParentProcessId) $($_.CommandLine)" }
    $report += '--- visible windows (pid|texts)'
    $report += [Win]::Dump()
    $report += '--- files'
    $report += "$env:SystemDrive\telefs-preferences.exe", "$env:SystemDrive\write-buffer-mb.txt", "$env:LOCALAPPDATA\Programs\TeleFS", "${env:ProgramFiles(x86)}\WinFsp\bin\winfsp-x64.dll" |
        ForEach-Object { "$_ exists=$(Test-Path $_)" }
    $report | Out-String -Width 400 | Tee-Object "$out\installer-stuck-$App-$Run.txt" | Write-Host
    Save-Screen 'installer'
    Save-Summary 'installer timed out'
    exit 0
}
if ($installer.ExitCode -ne 0) { Save-Summary "installer failed with exit code $($installer.ExitCode)"; exit 0 }
$shell = New-Object -ComObject WScript.Shell
$targets = @(Get-ChildItem $menus -Recurse -Filter *.lnk | Where-Object { $before -notcontains $_.FullName } |
    ForEach-Object { $shell.CreateShortcut($_.FullName).TargetPath } |
    Where-Object { $_ -like '*.exe' -and (Split-Path $_ -Leaf) -notmatch '^unins' })
if (-not $targets) { Save-Summary 'installed, but no Start menu shortcut found'; exit 0 }
$exe = $targets[0]
$dir = Split-Path $exe
Write-Host "Launching $exe"
Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -like "$dir\*" } |
    ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }

$root = Start-Process $exe -WorkingDirectory $dir -PassThru
$seen = @{ $root.Id = $root.StartTime.AddSeconds(-1) }
$clock = [Diagnostics.Stopwatch]::StartNew()
while ($clock.Elapsed.TotalSeconds -lt $WaitSeconds) {
    Update-Tree $seen (Get-CimInstance Win32_Process) $dir
    Start-Sleep -Seconds 2
}
$processes = Get-CimInstance Win32_Process
$services = @(Get-CimInstance Win32_Service | Where-Object { $servicesBefore -notcontains $_.Name })
$summary.new_services = ($services | ForEach-Object { "$($_.Name)=$($_.State)" }) -join '; '
foreach ($p in $processes | Where-Object { @($services.ProcessId) -contains $_.ProcessId -and $_.ProcessId -ne 0 }) {
    $seen[[int]$p.ProcessId] = $p.CreationDate
}
Update-Tree $seen $processes $dir

Save-Screen 'screen'

$memory = @{}
Get-CimInstance Win32_PerfRawData_PerfProc_Process | ForEach-Object { $memory[[int]$_.IDProcess] = $_ }
$members = @($processes | Where-Object { $seen.ContainsKey([int]$_.ProcessId) -and $memory.ContainsKey([int]$_.ProcessId) } |
    ForEach-Object {
        $m = $memory[[int]$_.ProcessId]
        [pscustomobject]@{ app = $App; run = $Run; pid = $_.ProcessId; parent = $_.ParentProcessId; name = $_.Name
            private_ws_bytes = [long]$m.WorkingSetPrivate; private_bytes = [long]$m.PrivateBytes
            command_line = $_.CommandLine }
    })
if (-not $members) { Save-Summary "no process left after $WaitSeconds s"; exit 0 }
$members | Export-Csv "$out\processes-$App-$Run.csv" -NoTypeInformation
$members | Format-Table pid, parent, name, private_ws_bytes, private_bytes -AutoSize | Out-String -Width 200 | Write-Host

$windows = @([Win]::Visible() | Where-Object { $seen.ContainsKey([int]($_ -split '\|')[0]) })
$summary.windows = $windows -join '; '
$summary.processes = $members.Count
if (-not $windows) { Save-Summary 'running, but no visible window'; exit 0 }
$summary.private_ws_bytes = ($members | Measure-Object private_ws_bytes -Sum).Sum
$summary.private_bytes = ($members | Measure-Object private_bytes -Sum).Sum
Save-Summary 'ok'
