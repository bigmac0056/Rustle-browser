# Run only the checkout's debug executable with a fresh disposable profile.
$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw 'Windows is required' }
Add-Type -Namespace RustleQA -Name Frame -MemberDefinition @'
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern int GetWindowLongW(System.IntPtr hwnd, int index);
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern bool PostMessageW(System.IntPtr hwnd, uint msg, System.UIntPtr wParam, System.IntPtr lParam);
'@
function Wait-RustleWindowStyle([int]$expected) {
    # WS_CAPTION, WS_THICKFRAME, WS_MINIMIZE, WS_MAXIMIZE
    $mask = 0x21C40000
    for ($i = 0; $i -lt 150; $i++) {
        $app.Refresh()
        if ($app.HasExited) { throw 'Rustle exited before the window check' }
        $handle = $app.MainWindowHandle
        if ($handle -ne [IntPtr]::Zero) {
            $style = [RustleQA.Frame]::GetWindowLongW($handle, -16)
            if (($style -band $mask) -eq $expected) { return }
        }
        Start-Sleep -Milliseconds 100
    }
    throw ('Unexpected window style 0x{0:X}, expected masked 0x{1:X}' -f $style,$expected)
}
function Invoke-RustleSystemCommand([uint32]$command) {
    if (![RustleQA.Frame]::PostMessageW($app.MainWindowHandle, 0x112, [UIntPtr]$command, [IntPtr]::Zero)) {
        throw 'WM_SYSCOMMAND failed'
    }
}
$previous = $env:RUSTLE_STATE_KEY
$env:RUSTLE_STATE_KEY = 'qa-frame-' + [guid]::NewGuid().ToString('N').Substring(0,16)
try {
    $app = Start-Process "$PSScriptRoot/../target/debug/rustle.exe" -PassThru
    Wait-RustleWindowStyle 0x40000
    Invoke-RustleSystemCommand 0xF030
    Wait-RustleWindowStyle 0x1040000
    Invoke-RustleSystemCommand 0xF120
    Wait-RustleWindowStyle 0x40000
    Invoke-RustleSystemCommand 0xF020
    Wait-RustleWindowStyle 0x20040000
    Invoke-RustleSystemCommand 0xF120
    Wait-RustleWindowStyle 0x40000
    if (!$app.CloseMainWindow() -or !$app.WaitForExit(15000) -or $app.ExitCode -ne 0) {
        throw 'Rustle did not close cleanly'
    }
    Write-Host 'PASS no duplicate Win32 title bar, sizing border retained, maximize, minimize, restore and close'
} finally {
    if ($app -and !$app.HasExited) { $app.Kill() }
    $env:RUSTLE_STATE_KEY = $previous
}
