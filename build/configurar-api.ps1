$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
$apiId = Read-Host 'API ID'
$secret = Read-Host 'API Hash (oculto)' -AsSecureString
$ptr = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($secret)
try {
    @{ apiId = $apiId; apiHash = [Runtime.InteropServices.Marshal]::PtrToStringBSTR($ptr) } |
        ConvertTo-Json -Compress | node build/definir-chave.js
    exit $LASTEXITCODE
} finally {
    [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($ptr)
    $secret.Dispose()
}
