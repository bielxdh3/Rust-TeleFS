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
Copy-Item -LiteralPath (Join-Path $root 'target/release/telefs-agent.exe') -Destination $payload
Copy-Item -LiteralPath (Join-Path $root 'target/release/telefs.exe') -Destination $payload
Copy-Item -LiteralPath (Join-Path $root 'target/release/telefs-fs-host.exe') -Destination $payload
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'README.txt') -Destination $payload
Copy-Item -LiteralPath (Join-Path $root 'vendor/LICENSE-winfsp.txt') -Destination (Join-Path $payload 'LICENSE-winfsp.txt')

$installer = Join-Path $PSScriptRoot 'installer.nsi'
& makensis.exe "/DVERSION=$Version" "/DPAYLOAD_DIR=$payload" "/DOUTPUT_DIR=$artifacts" $installer
if ($LASTEXITCODE -ne 0) {
    throw "makensis failed with exit code $LASTEXITCODE"
}

$portable = Join-Path $artifacts "TeleFS-Portable-x64-$Version-unsigned.zip"
Compress-Archive -Path (Join-Path $payload '*') -DestinationPath $portable -CompressionLevel Optimal
$checksums = foreach ($file in Get-ChildItem -LiteralPath $artifacts -File | Sort-Object Name) {
    $hash = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash *$($file.Name)"
}
$checksums | Set-Content -LiteralPath (Join-Path $artifacts 'SHA256SUMS.txt') -Encoding ascii
