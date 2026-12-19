# Run only the checkout's debug executable with a fresh disposable profile.
$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw 'Windows is required' }
Add-Type -Namespace RustleQA -Name Frame -MemberDefinition @'
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern int GetWindowLongW(System.IntPtr hwnd, int index);
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern bool PostMessageW(System.IntPtr hwnd, uint msg, System.UIntPtr wParam, System.IntPtr lParam);
private delegate bool Visitor(System.IntPtr hwnd, System.IntPtr data);
[System.Runtime.InteropServices.DllImport("user32.dll")]
private static extern bool EnumWindows(Visitor callback, System.IntPtr data);
[System.Runtime.InteropServices.DllImport("user32.dll")]
private static extern uint GetWindowThreadProcessId(System.IntPtr hwnd, out uint processId);
[System.Runtime.InteropServices.DllImport("user32.dll", CharSet=System.Runtime.InteropServices.CharSet.Unicode)]
private static extern int GetClassName(System.IntPtr hwnd, System.Text.StringBuilder name, int size);

// Tao 0.38.0 uses "Window Class" for its top-level window. WebView2
// and console helper windows must never receive the system commands.
public static System.IntPtr BrowserWindow(uint processId) {
    var result = System.IntPtr.Zero;
    EnumWindows((hwnd, _) => {
        uint owner;
        GetWindowThreadProcessId(hwnd, out owner);
        if (owner != processId) return true;
        var name = new System.Text.StringBuilder(256);
        GetClassName(hwnd, name, name.Capacity);
        if (name.ToString() != "Window Class") return true;
        result = hwnd;
        return false;
    }, System.IntPtr.Zero);
    return result;
}
'@
function Wait-RustleWindowStyle([int]$expected) {
    # WS_CAPTION, WS_THICKFRAME, WS_MINIMIZE, WS_MAXIMIZE
    $mask = 0x21C40000
    for ($i = 0; $i -lt 150; $i++) {
        $app.Refresh()
        if ($app.HasExited) { throw 'Rustle exited before the window check' }
        $handle = [RustleQA.Frame]::BrowserWindow($app.Id)
        if ($handle -ne [IntPtr]::Zero) {
            $style = [RustleQA.Frame]::GetWindowLongW($handle, -16)
            if (($style -band $mask) -eq $expected) {
                Write-Host ('PASS Tao style 0x{0:X}' -f $style)
                return
            }
        }
        Start-Sleep -Milliseconds 100
    }
    throw ('Unexpected window style 0x{0:X}, expected masked 0x{1:X}' -f $style,$expected)
}
function Invoke-RustleSystemCommand([uint32]$command) {
    $target = [RustleQA.Frame]::BrowserWindow($app.Id)
    if ($target -eq [IntPtr]::Zero) { throw 'Browser window missing' }
    if (![RustleQA.Frame]::PostMessageW($target, 0x112, [UIntPtr]$command, [IntPtr]::Zero)) {
        throw 'WM_SYSCOMMAND failed'
    }
}
$previous = $env:RUSTLE_STATE_KEY
$env:RUSTLE_STATE_KEY = 'qa-frame-' + [guid]::NewGuid().ToString('N').Substring(0,16)
try {
    $app = Start-Process "$PSScriptRoot/../target/debug/rustle.exe" -PassThru -NoNewWindow
    Wait-RustleWindowStyle 0x40000
    Invoke-RustleSystemCommand 0xF030
    Wait-RustleWindowStyle 0x1040000
    Invoke-RustleSystemCommand 0xF120
    Wait-RustleWindowStyle 0x40000
    Invoke-RustleSystemCommand 0xF020
    Wait-RustleWindowStyle 0x20040000
    Invoke-RustleSystemCommand 0xF120
    Wait-RustleWindowStyle 0x40000
    Invoke-RustleSystemCommand 0xF060
    if (!$app.WaitForExit(15000) -or $app.ExitCode -ne 0) {
        throw 'Rustle did not close cleanly'
    }
    Write-Host 'PASS no duplicate Win32 title bar, sizing border retained, maximize, minimize, restore and close'
} finally {
    if ($app -and !$app.HasExited) { $app.Kill() }
    $env:RUSTLE_STATE_KEY = $previous
}
