# Rustle for Windows x64

The MSI installs Rustle for the current user in %LOCALAPPDATA%\Rustle Browser.
It adds Rustle to the user's Start menu and Installed apps. It does not set
default-browser associations, run custom actions, attempt elevation, or install
system dependencies. Settings, browsing data and credentials are outside the
installer's scope. To remove the application, choose Rustle in **Settings →
Apps → Installed apps**. Windows Installer removes its own files and settings,
not browsing data.

## Runtime prerequisite

Rustle needs Microsoft's **WebView2 Evergreen Runtime**, not simply the Edge
browser. If needed, download the Evergreen Runtime (x64 Standalone Installer
for offline installation) from [Microsoft's official page](https://developer.microsoft.com/microsoft-edge/webview2/).
Neither Rustle package downloads or bundles WebView2. The portable EXE is the
same application binary, **not** an installer; portable here means no Rustle
install step, not that profiles travel alongside the EXE. Keep the release
license and notices with it. The initial release is unsigned; verify the
published SHA-256 checksums before testing. Do not bypass OS security warnings.

## Building the packages

Use x64 Windows, Rust plus the MSVC x64 C++ tools, PowerShell 7.2+, .NET SDK
with an installed x64 .NET 8 or later runtime, and the pinned official
[WiX 4.0.6 tool](https://www.nuget.org/packages/wix/4.0.6). WiX 4 uses
.NET 6 as its target; the script scopes major-runtime roll-forward to
WiX, so a newer installed runtime can be used rather than installing EOL
.NET 6. WiX 4 is covered by its [tagged license](https://github.com/wixtoolset/wix/blob/v4.0.6/LICENSE.TXT);
[the separate maintenance fee starts with WiX 6](https://docs.firegiant.com/wix/osmf/faq/).

From the repo root in PowerShell, with the project license and third-party
notices present and the working tree at the desired release version:

    cargo build --locked --release --target x86_64-pc-windows-msvc -p rustle
    dotnet tool install wix --version 4.0.6 --tool-path .release-tools/wix --source https://api.nuget.org/v3/index.json
    ./packaging/windows/package.ps1 -Version 0.1.0 -BinaryPath target/x86_64-pc-windows-msvc/release/rustle.exe -OutputDir dist -WixExe .release-tools/wix/wix.exe

Use a fresh output directory; the packager does not overwrite existing release
files. It validates architecture before packaging and includes LICENSE.txt
and THIRD_PARTY_NOTICES.md in the MSI. WiX validation is not disabled.

A successful build on a Windows CI runner is not evidence of install,
upgrade or browser runtime behavior. On a Windows x64 machine with WebView2,
test MSI installation as a non-admin user, Start menu launch, normal browsing,
an upgrade with a strictly higher three-part version, and uninstall. Verify
the old application is replaced, browsing data remains, no UAC prompt is
expected for ordinary per-user install, and the shortcut is cleaned up.
Also launch the raw EXE separately. No Windows GUI verification is claimed here.
