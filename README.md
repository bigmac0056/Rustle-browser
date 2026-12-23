<p align="center">
  <img src="docs/readme/rustle.svg" width="100%" alt="Rustle Browser">
</p>

<h3 align="center">A place for every project, even the ones you put on hold.</h3>

<p align="center">
  <strong>English</strong> · <a href="README.ru.md">Русский</a>
  &nbsp; &nbsp; <a href="#download">Download</a> · <a href="#first-five-minutes">Quick tour</a> · <a href="GUIDE.ru.md">Guide (RU)</a> · <a href="https://github.com/bigmac0056/Rustle-browser/releases">Releases</a>
</p>

<p align="center">
  <img src="docs/readme/porcelain.png" width="49%" alt="Rustle on macOS in a light theme with tabs across the top">
  <img src="docs/readme/night.png" width="49%" alt="Rustle on macOS in a dark neon theme with tabs on the left">
</p>

**Rustle** is an open-source desktop browser built in Rust. Give each project its own workspace, keep your logins across workspaces, and save a whole set of tabs to pick up again next week.

## Download

| Platform | Latest build | Web engine |
| --- | --- | --- |
| macOS · Apple Silicon | [DMG via Releases](https://github.com/bigmac0056/Rustle-browser/releases/latest) · [ZIP](https://github.com/bigmac0056/Rustle-browser/releases/latest/download/Rustle-macos-arm64.zip) | WKWebView |
| Windows · x64 | [Portable EXE](https://github.com/bigmac0056/Rustle-browser/releases/latest/download/Rustle-windows-x64.exe) | [WebView2 Evergreen](https://developer.microsoft.com/microsoft-edge/webview2/) |
| Arch Linux / Omarchy · x86_64 | [Arch package](https://github.com/bigmac0056/Rustle-browser/releases/latest/download/rustle-arch-x86_64.pkg.tar.zst) · [Setup](OMARCHY-QUICKSTART.md) | WebKitGTK 4.1 |

> [!NOTE]
> Rustle is in preview. The interface is in Russian. Features and site compatibility vary by platform. The macOS build is not notarized and the Windows executable has no Authenticode signature. [How to verify a download](docs/release.md)

## First five minutes

1. **Give your tabs a home.** Create a workspace for a course or a side project. Switch back to your personal tabs without signing in again. Move the tab bar to any edge of the window.
2. **Find a tab by typing three letters.** Open YouTube, switch to another tab, then press <kbd>⌘</kbd> + <kbd>K</kbd> or <kbd>Ctrl</kbd> + <kbd>K</kbd>. Type `ytb` and jump back to YouTube.
3. **Put a project on hold.** In the command palette, choose **Библиотека сессий и инструменты**. Name the set, pick a color and add tags. Reopening it adds the saved URLs alongside your current tabs. Private tabs and unfinished forms stay out of the set.

## When you need more room

| Task | How it works |
| --- | --- |
| **Compare two pages** | Open a reference and your work side by side in Split View. Switch to reader mode for a long article. |
| **Capture the whole page** | On macOS, choose **Вся страница** to save a PNG up to 40 MP without the browser controls. **Видимая часть** captures just the viewport. |
| **Control distractions** | Filter ads and trackers, adjust protection per site and review rule matches on macOS. |
| **Make it yours** | Choose a theme, reorder toolbar buttons and export settings without site data, sessions or API keys. |

### Optional extras

- **AI sidebar** · Connect a local Ollama model or configure a remote provider. Preview page context before sending it. On macOS, a proposed page action requires separate confirmation. [Setup](GUIDE.ru.md#ии-сайдбар)
- **Bitwarden OSS** · Included in the Mac release for macOS 15.4+. Enable it under **Расширения → Включить Bitwarden** and choose which sites it can access. Sync manually when needed. [Details](GUIDE.ru.md#bitwarden-для-macos)

## Build from source

CI uses Rust 1.100.1. Install Xcode Command Line Tools on macOS, MSVC x64 and the Windows SDK on Windows, or GTK 3 and WebKitGTK 4.1 on Arch.

```sh
git clone https://github.com/bigmac0056/Rustle-browser.git
cd Rustle-browser
cargo run --locked -p rustle
```

[Development guide (RU)](GUIDE.ru.md) · [Product spec](SPEC.md) · [IPC](docs/ipc.md) · [Memory benchmark](bench/macos/README.md) · [Report an issue](https://github.com/bigmac0056/Rustle-browser/issues)

[MIT license](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.md) · [Wallpaper credits](docs/wallpapers.md)
