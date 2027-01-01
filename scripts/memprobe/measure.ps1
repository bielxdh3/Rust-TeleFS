# Memory breakdown of one telefs.exe start. Runs only on a throwaway CI runner.
$ErrorActionPreference = 'Stop'
if (-not $env:GITHUB_ACTIONS) { throw 'CI runner only.' }
$out = (New-Item -ItemType Directory -Force memprobe-out).FullName

Add-Type @'
using System; using System.Collections.Generic; using System.Runtime.InteropServices;
public static class Regions {
    [StructLayout(LayoutKind.Sequential)] struct Mbi {
        public IntPtr Base, AllocationBase; public uint AllocationProtect, Partition;
        public IntPtr Size; public uint State, Protect, Type;
    }
    [DllImport("kernel32.dll")] static extern IntPtr VirtualQueryEx(IntPtr p, IntPtr a, out Mbi m, IntPtr n);
    // Committed bytes, one line per allocation and type: "base;type;protect;committed".
    public static List<string> Walk(IntPtr process) {
        var sum = new SortedDictionary<string, long>();
        long address = 0; Mbi m;
        while (VirtualQueryEx(process, (IntPtr)address, out m, (IntPtr)Marshal.SizeOf(typeof(Mbi))) != IntPtr.Zero) {
            if (m.State == 0x1000) {
                var type = m.Type == 0x20000 ? "private" : m.Type == 0x40000 ? "mapped" : "image";
                var key = m.AllocationBase.ToInt64().ToString("X") + ";" + type + ";" + m.AllocationProtect.ToString("X");
                long old; sum.TryGetValue(key, out old); sum[key] = old + m.Size.ToInt64();
            }
            long next = m.Base.ToInt64() + m.Size.ToInt64();
            if (next <= address) break;
            address = next;
        }
        var list = new List<string>();
        foreach (var e in sum) list.Add(e.Key + ";" + e.Value);
        return list;
    }
}
'@
Add-Type -AssemblyName System.Windows.Forms, System.Drawing

Invoke-WebRequest https://download.sysinternals.com/files/VMMap.zip -OutFile "$env:RUNNER_TEMP\vmmap.zip"
Expand-Archive "$env:RUNNER_TEMP\vmmap.zip" "$env:RUNNER_TEMP\vmmap" -Force
$vmmap = "$env:RUNNER_TEMP\vmmap\vmmap64.exe"

$probe = (Resolve-Path target\release\telefs.exe).Path

Get-CimInstance Win32_Processor | Format-List Name, NumberOfLogicalProcessors | Out-String | Tee-Object "$out\machine.txt" | Write-Host
(Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory | Tee-Object -Append "$out\machine.txt" | Write-Host
$clean = @(
    @{ name = 'clean';           mem = '';    heap = '';  args = @() }
    @{ name = 'clean-low';       mem = 'low'; heap = '';  args = @() }
)
$after = @(
    @{ name = 'installed';       mem = '';    heap = '';  args = @() }
    @{ name = 'installed-heap';  mem = '';    heap = '1'; args = @() }
    @{ name = 'installed-low';   mem = 'low'; heap = '';  args = @() }
    @{ name = 'installed-low-heap'; mem = 'low'; heap = '1'; args = @() }
)
function Save-Profile($name) {
    Get-ChildItem "$env:APPDATA\TeleFS", "$env:LOCALAPPDATA\TeleFS" -Recurse -File -ErrorAction SilentlyContinue |
        ForEach-Object { "== $($_.FullName) $($_.Length)"; if ($_.Extension -eq '.json') { Get-Content $_.FullName -Raw } } |
        Set-Content "$out\profile-$name.txt"
}
function Install-Release {
    $release = Join-Path $env:RUNNER_TEMP 'TeleFS-Setup-x64-1.0.1-unsigned.exe'
    Invoke-WebRequest 'https://github.com/bielxdh3/Rust-TeleFS/releases/download/v1.0.1/TeleFS-Setup-x64-1.0.1-unsigned.exe' -OutFile $release
    if ((Get-FileHash $release -Algorithm SHA256).Hash -ne '821cafbd95d64eb260d166f351c9e8d8a391f228c850fa3afd4eb26cf6c0b6ca') { throw 'SHA256 mismatch' }
    $setup = Start-Process $release -ArgumentList '/S' -PassThru
    $null = $setup.Handle
    if (-not $setup.WaitForExit(240000) -or $setup.ExitCode -ne 0) { throw 'TeleFS 1.0.1 setup failed' }
}
$variants = $clean + $after
foreach ($v in $variants) { $v.exe = $probe }
$rows = @()
foreach ($phase in 'clean', 'installed') {
    if ($phase -eq 'installed') { Save-Profile 'clean'; Install-Release; Save-Profile 'installed' }
    foreach ($run in 1..2) {
    foreach ($v in $(if ($phase -eq 'clean') { $clean } else { $after })) {
        Get-Process telefs, telefs-agent -ErrorAction SilentlyContinue | Stop-Process -Force
        Start-Sleep 3
        $id = "$($v.name)-$run"
        $env:TELEFS_PROBE_MEM = $v.mem
        $env:TELEFS_PROBE_HEAP = $v.heap
        $env:TELEFS_PROBE_REPORT = "$out\allocator-$id.txt"
        $start = @{ FilePath = $v.exe; WorkingDirectory = (Split-Path $v.exe); PassThru = $true }
        if ($v.args) { $start.ArgumentList = $v.args }
        $p = Start-Process @start
        Start-Sleep 60
        $p.Refresh()
        if ($p.HasExited) { throw "$id exited with $($p.ExitCode)" }
        $m = Get-CimInstance Win32_PerfRawData_PerfProc_Process -Filter "IDProcess=$($p.Id)"
        $regions = [Regions]::Walk($p.Handle) | ForEach-Object {
            $f = $_ -split ';'
            [pscustomobject]@{ base = $f[0]; type = $f[1]; protect = $f[2]; bytes = [long]$f[3] }
        }
        $regions | Export-Csv "$out\regions-$id.csv" -NoTypeInformation
        $p.Modules | ForEach-Object FileName | Sort-Object | Set-Content "$out\modules-$id.txt"
        if ($run -eq 1) {
            Start-Process $vmmap -ArgumentList '-accepteula', '-p', $p.Id, "$out\vmmap-$id.csv" -Wait
            $b = [Windows.Forms.SystemInformation]::VirtualScreen
            $bmp = New-Object Drawing.Bitmap $b.Width, $b.Height
            [Drawing.Graphics]::FromImage($bmp).CopyFromScreen($b.Location, [Drawing.Point]::Empty, $b.Size)
            $bmp.Save("$out\screen-$id.png")
        }
        $sum = { param($t) [math]::Round((($regions | Where-Object type -eq $t | Measure-Object bytes -Sum).Sum) / 1MB, 1) }
        $row = [pscustomobject]@{
            variant = $v.name; run = $run
            private_bytes_mib = [math]::Round($m.PrivateBytes / 1MB, 1)
            private_ws_mib = [math]::Round($m.WorkingSetPrivate / 1MB, 1)
            working_set_mib = [math]::Round($m.WorkingSet / 1MB, 1)
            commit_private_mib = & $sum 'private'; commit_mapped_mib = & $sum 'mapped'; commit_image_mib = & $sum 'image'
            threads = $p.Threads.Count
            big_blocks_mib = (($regions | Where-Object { $_.type -eq 'private' -and $_.bytes -ge 16MB } | Sort-Object bytes -Descending |
                ForEach-Object { [math]::Round($_.bytes / 1MB) }) -join ' ')
        }
        $rows += $row
        $row | Format-List | Out-String | Write-Host
        Stop-Process -Id $p.Id -Force
    }
    }
}
$rows | Export-Csv "$out\summary.csv" -NoTypeInformation
$rows | Format-Table -AutoSize | Out-String -Width 250 | Write-Host
Get-Content "$out\allocator-installed-1.txt" -ErrorAction SilentlyContinue | Select-Object -First 80 | Write-Host
