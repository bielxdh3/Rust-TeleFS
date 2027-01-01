$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\tree.ps1"

function P($id, $ppid, $min, $path = 'C:\Windows\x.exe') {
    [pscustomobject]@{ ProcessId = $id; ParentProcessId = $ppid; CreationDate = (Get-Date '2026-01-01').AddMinutes($min); ExecutablePath = $path }
}
function Assert-Tree($seen, $expected) {
    $got = ($seen.Keys | Sort-Object) -join ','
    if ($got -ne $expected) { throw "tree is [$got], expected [$expected]" }
}

$dir = 'C:\Apps\Demo'
$root = P 10 1 5
$seen = @{ 10 = $root.CreationDate }

# child and grandchild (listed before their parent), an unrelated process, a process older than
# the root that only reuses its PID as parent, and a detached helper run from the install folder
Update-Tree $seen @($root, (P 12 11 7), (P 11 10 6), (P 20 1 6), (P 40 10 1), (P 30 999 6 "$dir\helper.exe")) $dir
Assert-Tree $seen '10,11,12,30'

# 11 has exited: a child it left behind still belongs to the tree
Update-Tree $seen @($root, (P 13 11 8), (P 50 1 8 'C:\Apps\Demo2\other.exe')) $dir
Assert-Tree $seen '10,11,12,13,30'

'tree self-test passed'
