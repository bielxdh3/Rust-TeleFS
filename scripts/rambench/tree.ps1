# Adds to $seen (PID -> creation time) every process of the app: descendants of a tracked PID
# and anything running from the install folder. Exited PIDs stay in $seen so that their orphans count.
function Update-Tree([hashtable]$seen, $processes, [string]$installDir) {
    $prefix = $installDir.TrimEnd('\') + '\'
    do {
        $added = $false
        foreach ($p in $processes) {
            $id = [int]$p.ProcessId
            if ($seen.ContainsKey($id)) { continue }
            $parent = [int]$p.ParentProcessId
            # the date check rejects older processes whose parent PID was merely reused
            $child = $seen.ContainsKey($parent) -and $p.CreationDate -ge $seen[$parent]
            $installed = $p.ExecutablePath -and $p.ExecutablePath.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase)
            if ($child -or $installed) { $seen[$id] = $p.CreationDate; $added = $true }
        }
    } while ($added)
}
