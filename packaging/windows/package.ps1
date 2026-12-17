#requires -Version 7.2
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidatePattern('\A(?:0|[1-9][0-9]{0,2})\.(?:0|[1-9][0-9]{0,2})\.(?:0|[1-9][0-9]{0,4})\z')]
    [string] $Version,

    [Parameter(Mandatory)]
    [string] $BinaryPath,

    [Parameter(Mandatory)]
    [string] $OutputDir,

    [Parameter(Mandatory)]
    [string] $WixExe
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'Windows MSI packaging must run on Windows.' }

$release = [System.Version]::Parse($Version)
if ($release.Major -gt 255 -or $release.Minor -gt 255 -or $release.Build -gt 65535) {
    throw 'MSI version components must fit 255.255.65535.'
}

function Get-RegularFile([string] $Path) {
    $file = Get-Item -LiteralPath $Path
    if ($file -isnot [System.IO.FileInfo] -or $file.Length -eq 0 -or
        ($file.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
        throw "Required non-empty file missing: '$Path'."
    }
    return $file.FullName
}

function Assert-Amd64Executable([string] $Path) {
    # Only read the DOS/COFF and optional header magic. Never run the release EXE.
    $stream = [System.IO.File]::OpenRead($Path)
    try {
        $reader = [System.IO.BinaryReader]::new($stream)
        if ($stream.Length -lt 64 -or $reader.ReadUInt16() -ne 0x5A4D) {
            throw 'Expected a Windows PE application.'
        }
        $stream.Position = 0x3C
        $offset = $reader.ReadUInt32()
        if ($offset -lt 64 -or $offset -gt ($stream.Length - 26)) { throw 'Invalid PE header offset.' }
        $stream.Position = $offset
        if ($reader.ReadUInt32() -ne 0x00004550 -or $reader.ReadUInt16() -ne 0x8664) {
            throw 'Expected an x64 Windows PE binary (x86_64-pc-windows-msvc).'
        }
        $stream.Position = $offset + 20
        $optionalSize = $reader.ReadUInt16()
        $characteristics = $reader.ReadUInt16()
        if ($optionalSize -lt 2 -or ($offset + 24 + $optionalSize) -gt $stream.Length -or
            ($characteristics -band 0x0002) -eq 0 -or ($characteristics -band 0x2000) -ne 0 -or
            $reader.ReadUInt16() -ne 0x020B) {
            throw 'Expected an executable PE32+ application, not a DLL or object.'
        }
    } finally {
        $stream.Dispose()
    }
}

$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../..')).ProviderPath
$source = Get-RegularFile (Join-Path $PSScriptRoot 'Rustle.wxs')
$binary = Get-RegularFile $BinaryPath
$license = Get-RegularFile (Join-Path $root 'LICENSE')
$notices = Get-RegularFile (Join-Path $root 'THIRD_PARTY_NOTICES.md')
$wix = Get-RegularFile $WixExe
Assert-Amd64Executable $binary

# Keep this formula stable for already-released versions. UpgradeCode and component
# GUIDs in the WiX are stable across versions. WiX generates a fresh PackageCode.
$digest = [System.Security.Cryptography.SHA256]::HashData(
    [System.Text.Encoding]::UTF8.GetBytes("Rustle/Windows/x64/PerUser/v1/$Version")
)
$digest[6] = ($digest[6] -band 0x0f) -bor 0x80 # Application-specific UUID, version 8.
$digest[8] = ($digest[8] -band 0x3f) -bor 0x80
$productCode = [System.Guid]::ParseExact([Convert]::ToHexString($digest, 0, 16), 'N').ToString('B')

$out = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDir)
[void][System.IO.Directory]::CreateDirectory($out)
$stem = "Rustle-$Version-windows-x64"
$msi = Join-Path $out "$stem.msi"
$exe = Join-Path $out "$stem.exe"
if ((Test-Path -LiteralPath $msi) -or (Test-Path -LiteralPath $exe)) {
    throw 'The release output already exists. Use a fresh output folder.'
}

$stage = Join-Path $out ('.rustle-wix-' + [Guid]::NewGuid().ToString('N'))
[void][System.IO.Directory]::CreateDirectory($stage)
$originalRollForward = [Environment]::GetEnvironmentVariable('DOTNET_ROLL_FORWARD', 'Process')
try {
    # WiX 4.0.6 is a net6.0 tool. Permit a later installed major runtime instead of
    # adding an end-of-life .NET 6 installation on the Windows builder.
    [Environment]::SetEnvironmentVariable('DOTNET_ROLL_FORWARD', 'Major', 'Process')
    $toolVersion = (& $wix --version | Out-String).Trim()
    if ($LASTEXITCODE -ne 0 -or $toolVersion -notmatch '\A4\.0\.6(?:\+[A-Za-z0-9.-]+)?\z') {
        throw 'Expected the official WiX Toolset 4.0.6 dotnet tool.'
    }

    $stagedExe = Join-Path $stage 'Rustle.exe'
    $stagedMsi = Join-Path $stage "$stem.msi"
    $intermediate = Join-Path $stage 'obj'
    [void][System.IO.Directory]::CreateDirectory($intermediate)
    [System.IO.File]::Copy($binary, $stagedExe)
    [System.IO.File]::Copy($license, (Join-Path $stage 'LICENSE.txt'))
    [System.IO.File]::Copy($notices, (Join-Path $stage 'THIRD_PARTY_NOTICES.md'))
    $wixArgs = @(
        'build', $source,
        '-arch', 'x64',
        '-bindpath', $stage,
        '-intermediatefolder', $intermediate,
        '-d', "RustleVersion=$Version",
        '-d', "RustleProductCode=$productCode",
        '-o', $stagedMsi
    )
    & $wix @wixArgs
    if ($LASTEXITCODE -ne 0) { throw "WiX build failed (exit $LASTEXITCODE)." }
    [void](Get-RegularFile $stagedMsi)

    # Both outputs are complete before publishing them; File.Move never overwrites.
    [System.IO.File]::Move($stagedMsi, $msi)
    [System.IO.File]::Move($stagedExe, $exe)
    Write-Output $msi
    Write-Output $exe
} finally {
    [Environment]::SetEnvironmentVariable('DOTNET_ROLL_FORWARD', $originalRollForward, 'Process')
    if (Test-Path -LiteralPath $stage) {
        Remove-Item -LiteralPath $stage -Recurse -Force
    }
}
