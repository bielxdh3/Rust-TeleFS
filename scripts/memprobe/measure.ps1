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

# xperf names the code behind every VirtualAlloc.
$xperf = "${env:ProgramFiles(x86)}\Windows Kits\10\Windows Performance Toolkit\xperf.exe"
if (-not (Test-Path $xperf)) {
    $adk = Join-Path $env:RUNNER_TEMP 'adksetup.exe'
    Invoke-WebRequest 'https://go.microsoft.com/fwlink/?linkid=2289980' -OutFile $adk
    Start-Process $adk -ArgumentList '/quiet /norestart /features OptionId.WindowsPerformanceToolkit' -Wait
}
if (-not (Test-Path $xperf)) { throw 'xperf is not available' }

$probe = (Resolve-Path target\release\telefs.exe).Path
$symbols = "srv*$env:RUNNER_TEMP\sym*https://msdl.microsoft.com/download/symbols;$(Split-Path $probe)"

# The released 1.0.1, installed first, as in the measurement that found the problem.
$release = Join-Path $env:RUNNER_TEMP 'TeleFS-Setup-x64-1.0.1-unsigned.exe'
Invoke-WebRequest 'https://github.com/bielxdh3/Rust-TeleFS/releases/download/v1.0.1/TeleFS-Setup-x64-1.0.1-unsigned.exe' -OutFile $release
if ((Get-FileHash $release -Algorithm SHA256).Hash -ne '821cafbd95d64eb260d166f351c9e8d8a391f228c850fa3afd4eb26cf6c0b6ca') { throw 'SHA256 mismatch' }
$setup = Start-Process $release -ArgumentList '/S' -PassThru
$null = $setup.Handle
if (-not $setup.WaitForExit(240000) -or $setup.ExitCode -ne 0) { throw 'TeleFS 1.0.1 setup failed' }

$variants = @(
    @{ name = 'v101';    exe = "$env:LOCALAPPDATA\Programs\TeleFS\telefs.exe"; mem = '' }
    @{ name = 'v12';     exe = $probe; mem = '' }
    @{ name = 'v12-low'; exe = $probe; mem = 'low' }
)
$rows = @()
foreach ($run in 1..3) {
    foreach ($v in $variants) {
        Get-Process telefs, telefs-agent -ErrorAction SilentlyContinue | Stop-Process -Force
        Start-Sleep 3
        $id = "$($v.name)-$run"
        $env:TELEFS_PROBE_MEM = $v.mem
        $env:TELEFS_PROBE_REPORT = "$out\allocator-$id.txt"
        $trace = $run -le 2
        if ($trace) {
            & $xperf -on PROC_THREAD+LOADER+VIRT_ALLOC -stackwalk VirtualAlloc -BufferSize 1024 -MinBuffers 256 -f "$env:RUNNER_TEMP\kernel.etl"
            if ($LASTEXITCODE) { throw "xperf start failed: $LASTEXITCODE" }
        }
        $p = Start-Process -FilePath $v.exe -WorkingDirectory (Split-Path $v.exe) -PassThru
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
        $threads = $p.Threads.Count
        Stop-Process -Id $p.Id -Force
        if ($trace) {
            & $xperf -stop -d "$env:RUNNER_TEMP\trace.etl" | Out-Null
            $env:_NT_SYMBOL_PATH = $symbols
            & $xperf -i "$env:RUNNER_TEMP\trace.etl" -symbols -o "$env:RUNNER_TEMP\dump.txt" -a dumper | Out-Null
            # Keep every VirtualAlloc of this process, and the stack of those of 1 MiB or more.
            $big = @{}
            $kept = [System.Collections.Generic.List[string]]::new()
            foreach ($line in [System.IO.File]::ReadLines("$env:RUNNER_TEMP\dump.txt")) {
                if ($line -match "^\s*VirtualAlloc,\s*(\d+),[^(]*\(\s*$($p.Id)\),\s*(0x[0-9a-fA-F]+),\s*(0x[0-9a-fA-F]+),") {
                    $kept.Add($line)
                    if ([Convert]::ToInt64($Matches[3], 16) - [Convert]::ToInt64($Matches[2], 16) -ge 1MB) { $big[$Matches[1]] = $true }
                } elseif ($line -match '^\s*Stack,\s*(\d+),' -and $big.ContainsKey($Matches[1])) {
                    $kept.Add($line)
                }
            }
            $kept | Set-Content "$out\virtualalloc-$id.txt"
            if (-not $kept.Count) {
                Get-Content "$env:RUNNER_TEMP\dump.txt" | Select-String 'VirtualAlloc' | Select-Object -First 20 | Write-Host
            }
            Remove-Item "$env:RUNNER_TEMP\trace.etl", "$env:RUNNER_TEMP\dump.txt"
        }
        $sum = { param($t) [math]::Round((($regions | Where-Object type -eq $t | Measure-Object bytes -Sum).Sum) / 1MB, 1) }
        $row = [pscustomobject]@{
            variant = $v.name; run = $run; traced = $trace
            private_bytes_mib = [math]::Round($m.PrivateBytes / 1MB, 1)
            private_ws_mib = [math]::Round($m.WorkingSetPrivate / 1MB, 1)
            commit_private_mib = & $sum 'private'; commit_image_mib = & $sum 'image'
            threads = $threads
            big_blocks_mib = (($regions | Where-Object { $_.type -eq 'private' -and $_.bytes -ge 16MB } | Sort-Object bytes -Descending |
                ForEach-Object { [math]::Round($_.bytes / 1MB) }) -join ' ')
        }
        $rows += $row
        $row | Format-List | Out-String | Write-Host
    }
}
$rows | Export-Csv "$out\summary.csv" -NoTypeInformation
$rows | Format-Table -AutoSize | Out-String -Width 250 | Write-Host
