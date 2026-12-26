[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $Executable,
    [Parameter(Mandatory)] [version] $CurrentVersion
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$repo = 'exclude-barrier/OrsikTop'
$assetName = 'orsiktop-x86_64-pc-windows-msvc.zip'
$release = Invoke-RestMethod -Uri "https://api.github.com/repos/$repo/releases/latest" -TimeoutSec 20
$tag = [string] $release.tag_name
if ($tag -notmatch '^v(\d+\.\d+\.\d+)$' -or $release.draft -or $release.prerelease) {
    throw 'GitHub did not return a stable OrsikTop release.'
}
$latest = [version] $Matches[1]
if ($latest -le $CurrentVersion) {
    Write-Output "OrsikTop $CurrentVersion is up to date (latest stable release: $latest)."
    return
}

foreach ($name in @($assetName, "$assetName.sha256")) {
    if (@($release.assets | Where-Object name -CEQ $name).Count -ne 1) {
        throw "The release is missing a unique $name asset."
    }
}

$exe = Get-Item -LiteralPath $Executable
if ($exe.PSIsContainer -or $exe.Name -ine 'orsiktop.exe') {
    throw 'Expected an existing orsiktop.exe.'
}
$directory = $exe.DirectoryName
$lockPath = Join-Path $directory '.orsiktop-update.lock'
$lock = [IO.File]::Open($lockPath, 'OpenOrCreate', 'ReadWrite', 'None')
try {
    $stage = Join-Path $directory ('.orsiktop-update-' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $stage | Out-Null
    try {
        $base = "https://github.com/$repo/releases/download/$tag"
        $archive = Join-Path $stage $assetName
        $checksum = "$archive.sha256"
        Invoke-WebRequest -UseBasicParsing -Uri "$base/$assetName.sha256" -OutFile $checksum -TimeoutSec 20
        $record = ([IO.File]::ReadAllText($checksum)).Trim()
        $pattern = '^([0-9a-fA-F]{64})[ \t]+\*?' + [regex]::Escape($assetName) + '$'
        if ($record -notmatch $pattern) {
            throw 'Invalid checksum file for the Windows archive.'
        }
        $expected = $Matches[1]
        Invoke-WebRequest -UseBasicParsing -Uri "$base/$assetName" -OutFile $archive -TimeoutSec 60
        if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ine $expected) {
            throw 'Windows archive checksum mismatch. The current executable was not replaced.'
        }

        Add-Type -AssemblyName System.IO.Compression.FileSystem
        $replacement = Join-Path $stage 'orsiktop.exe'
        $zip = [IO.Compression.ZipFile]::OpenRead($archive)
        try {
            $entries = @($zip.Entries | Where-Object FullName -CEQ 'orsiktop.exe')
            if ($entries.Count -ne 1 -or $entries[0].Length -le 0 -or $entries[0].Length -gt 64MB) {
                throw 'Expected one bounded orsiktop.exe at the root of the archive.'
            }
            [IO.Compression.ZipFileExtensions]::ExtractToFile($entries[0], $replacement, $false)
        } finally {
            $zip.Dispose()
        }

        # Windows allows renaming a running image on the same volume. Keep the
        # previous executable available for rollback and for still-running copies.
        $backup = "$($exe.FullName).previous"
        if (Test-Path -LiteralPath $backup) {
            Remove-Item -LiteralPath $backup
        }
        [IO.File]::Move($exe.FullName, $backup)
        try {
            [IO.File]::Move($replacement, $exe.FullName)
        } catch {
            [IO.File]::Move($backup, $exe.FullName)
            throw
        }
        Write-Output "Updated OrsikTop from $CurrentVersion to $latest."
    } finally {
        foreach ($file in @($archive, $checksum, $replacement)) {
            if ($file -and (Test-Path -LiteralPath $file -PathType Leaf)) {
                Remove-Item -LiteralPath $file -ErrorAction SilentlyContinue
            }
        }
        Remove-Item -LiteralPath $stage -ErrorAction SilentlyContinue
    }
} finally {
    $lock.Dispose()
}
