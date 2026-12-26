param(
    [Parameter(Mandatory)] [string] $Binary,
    [Parameter(Mandatory)] [string] $OutputDirectory
)

$ErrorActionPreference = 'Stop'
$repository = Split-Path -Parent $PSScriptRoot
$executable = Get-Item -LiteralPath $Binary
if ($executable.PSIsContainer -or $executable.Name -ne 'orsiktop.exe') {
    throw 'Expected a built orsiktop.exe.'
}
$destination = New-Item -ItemType Directory -Path $OutputDirectory -Force
$archive = Join-Path $destination.FullName 'orsiktop-x86_64-pc-windows-msvc.zip'

Compress-Archive -LiteralPath @(
    $executable.FullName
    (Join-Path $PSScriptRoot 'orsiktop-update.ps1')
    (Join-Path $repository 'LICENSE')
    (Join-Path $repository 'NOTICE')
) -DestinationPath $archive -Force

$sha256 = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
$checksum = "$sha256  $([IO.Path]::GetFileName($archive))`n"
[IO.File]::WriteAllText("$archive.sha256", $checksum, [Text.Encoding]::ASCII)
