param(
    [Parameter(Mandatory = $true)]
    [string]$Version
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$runKey = "$env:GITHUB_RUN_ID-$env:GITHUB_RUN_ATTEMPT"
$staging = Join-Path $env:RUNNER_TEMP "telefs-package-$runKey"
$payload = Join-Path $staging 'payload'
$artifacts = Join-Path $staging 'artifacts'

New-Item -ItemType Directory -Path $payload -Force | Out-Null
New-Item -ItemType Directory -Path $artifacts -Force | Out-Null
$winFspMsi = Join-Path $staging 'winfsp.msi'
$winFspMsiUrl = 'https://github.com/winfsp/winfsp/releases/download/v2.1/winfsp-2.1.25156.msi'
$winFspSha256 = '073A70E00F77423E34BED98B86E600DEF93393BA5822204FAC57A29324DB9F7A'
Invoke-WebRequest -Uri $winFspMsiUrl -OutFile $winFspMsi
$actualWinFspHash = (Get-FileHash -LiteralPath $winFspMsi -Algorithm SHA256).Hash.ToUpperInvariant()
if ($actualWinFspHash -ne $winFspSha256) {
    throw 'WinFsp MSI SHA-256 mismatch'
}
Copy-Item -LiteralPath (Join-Path $root 'target/release/telefs-agent.exe') -Destination $payload
Copy-Item -LiteralPath (Join-Path $root 'target/release/telefs.exe') -Destination $payload
Copy-Item -LiteralPath (Join-Path $root 'target/release/telefs-fs-host.exe') -Destination $payload
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'README.txt') -Destination $payload
Copy-Item -LiteralPath (Join-Path $root 'vendor/LICENSE-winfsp.txt') -Destination (Join-Path $payload 'LICENSE-winfsp.txt')

$installer = Join-Path $PSScriptRoot 'installer.nsi'
# /WX: a warning here once shipped a truncated msiexec command line.
& makensis.exe /WX "/DVERSION=$Version" "/DPAYLOAD_DIR=$payload" "/DWINFSP_MSI=$winFspMsi" "/DOUTPUT_DIR=$artifacts" $installer
if ($LASTEXITCODE -ne 0) {
    throw "makensis failed with exit code $LASTEXITCODE"
}

# Only the portable ZIP gets the marker that keeps its data next to the exe; the installer was
# built from $payload above and never has it.
$portableDir = Join-Path $staging 'portable-files'
New-Item -ItemType Directory -Path $portableDir -Force | Out-Null
Copy-Item -Path (Join-Path $payload '*') -Destination $portableDir -Recurse
Set-Content -LiteralPath (Join-Path $portableDir 'portable') -Value 'Keep TeleFS data in the TeleFS-data folder next to the exe.' -Encoding ascii
$portable = Join-Path $artifacts "TeleFS-Portable-x64-$Version-unsigned.zip"
Compress-Archive -Path (Join-Path $portableDir '*') -DestinationPath $portable -CompressionLevel Optimal
$checksums = foreach ($file in Get-ChildItem -LiteralPath $artifacts -File | Sort-Object Name) {
    $hash = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash *$($file.Name)"
}
$checksums | Set-Content -LiteralPath (Join-Path $artifacts 'SHA256SUMS.txt') -Encoding ascii
