$ErrorActionPreference = 'Stop'
$root = Join-Path ([IO.Path]::GetTempPath()) ('orsiktop-updater-test-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $root | Out-Null
try {
    $packageDir = Join-Path $root 'package'
    New-Item -ItemType Directory -Path $packageDir | Out-Null
    $exe = Join-Path $root 'orsiktop.exe'
    $assetName = 'orsiktop-x86_64-pc-windows-msvc.zip'
    $fixture = Join-Path $root $assetName
    Set-Content -LiteralPath $exe -Value 'previous executable'
    Set-Content -LiteralPath (Join-Path $packageDir 'orsiktop.exe') -Value 'replacement executable'
    Compress-Archive -LiteralPath (Join-Path $packageDir 'orsiktop.exe') -DestinationPath $fixture
    $correctHash = (Get-FileHash -LiteralPath $fixture -Algorithm SHA256).Hash
    $testHash = '0' * 64
    $updater = Join-Path $PSScriptRoot '../orsiktop-update.ps1'

    function Invoke-RestMethod($Uri, $TimeoutSec) {
        if ($Uri -ne 'https://api.github.com/repos/exclude-barrier/OrsikTop/releases/latest') {
            throw "Unexpected release endpoint: $Uri"
        }
        @{tag_name = 'v9.9.9'; assets = @(@{name = $assetName}, @{name = "$assetName.sha256"})}
    }

    function Invoke-WebRequest($Uri, $OutFile, $TimeoutSec, [switch] $UseBasicParsing) {
        $base = 'https://github.com/exclude-barrier/OrsikTop/releases/download/v9.9.9'
        switch ($Uri) {
            "$base/$assetName.sha256" { Set-Content -LiteralPath $OutFile -Value "$testHash  $assetName" }
            "$base/$assetName" { Copy-Item -LiteralPath $fixture -Destination $OutFile }
            default { throw "Unexpected download endpoint: $Uri" }
        }
    }

    try {
        & $updater -Executable $exe -CurrentVersion '0.9.1'
        throw 'Expected a checksum mismatch'
    } catch {
        if ($_.Exception.Message -notmatch 'archive checksum mismatch') { throw }
    }
    if ((Get-Content -LiteralPath $exe) -ne 'previous executable') {
        throw 'The updater changed the executable despite a checksum mismatch.'
    }

    $testHash = $correctHash
    & $updater -Executable $exe -CurrentVersion '0.9.1'
    if ((Get-Content -LiteralPath $exe) -ne 'replacement executable' -or
        (Get-Content -LiteralPath "$exe.previous") -ne 'previous executable') {
        throw 'The updater failed to replace the executable or save the previous version.'
    }

    $testHash = '0' * 64
    & $updater -Executable $exe -CurrentVersion '9.9.9'
    if ((Get-Content -LiteralPath $exe) -ne 'replacement executable') {
        throw 'The up-to-date check changed the executable.'
    }
} finally {
    # Delete only the generated test directory after verifying its resolved path.
    $actual = (Resolve-Path -LiteralPath $root).Path
    if ($actual -eq [IO.Path]::GetFullPath($root) -and
        (Split-Path -Leaf $actual) -match '^orsiktop-updater-test-[0-9a-f]{32}$') {
        Remove-Item -LiteralPath $actual -Recurse -Force
    }
}
