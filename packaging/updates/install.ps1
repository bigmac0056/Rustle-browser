$ErrorActionPreference = 'Stop'
$old = Get-Process -Id ([int]$env:RUSTLE_PID) -ErrorAction SilentlyContinue
if ($old -and !$old.WaitForExit(60000)) { throw 'Browser still running' }
$exe = $env:RUSTLE_EXE
$dir = Split-Path -LiteralPath $exe
$tmp = Join-Path $dir ('.rustle-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $tmp | Out-Null
$next = Join-Path $tmp 'Rustle.exe'
$backup = Join-Path $tmp 'previous.exe'
function Test-RustlePackage($file,$phase) {
    $profile = Join-Path $tmp "qa-release-$phase"
    $p = Start-Process -FilePath $file -ArgumentList ('--release-smoke "' + $profile + '"') -PassThru
    if (!$p.WaitForExit(90000)) { $p.Kill(); throw 'Smoke timed out' }
    if ($p.ExitCode -ne 0) { throw 'Smoke failed' }
}
try {
    Copy-Item -LiteralPath $env:RUSTLE_ASSET -Destination $next
    if ((Get-FileHash -LiteralPath $next -Algorithm SHA256).Hash -ne $env:RUSTLE_EXPECTED) { throw 'Hash mismatch' }
    Test-RustlePackage $next 'before'
    [IO.File]::Replace($next,$exe,$backup)
    try {
        Test-RustlePackage $exe 'after'
        if ($env:RUSTLE_NO_RESTART -ne '1') { Start-Process -FilePath $exe }
    } catch {
        [IO.File]::Replace($backup,$exe,(Join-Path $tmp 'rejected.exe'))
        if ($env:RUSTLE_NO_RESTART -ne '1') { Start-Process -FilePath $exe }
        throw
    }
    Remove-Item -LiteralPath $backup
    Remove-Item -LiteralPath $env:RUSTLE_ASSET
} finally {
    # WebView2 child processes can briefly retain LevelDB logs after the smoke exits.
    if (!(Test-Path -LiteralPath $backup)) {
        for ($attempt = 0; $attempt -lt 30; $attempt++) {
            if (!(Test-Path -LiteralPath $tmp)) { break }
            try {
                Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction Stop
                break
            } catch {
                if ($attempt -eq 29) { throw }
                Start-Sleep -Milliseconds 500
            }
        }
    }
}
