<h1 align="center">
  <img src="assets/logo-rounded.png" width="96" alt="Corti" align="absmiddle">
  Corti
</h1>

Corti is a lightweight, fast native Spotify client for macOS (primary), Linux, and Windows, designed to stay out of your way and use very little memory and CPU — it typically idles around **80–100 MB of RAM**, compared with roughly **600 MB to over 1 GB** commonly reported for Spotify's official desktop client (actual usage varies by OS, version, cache, and playback state). Release builds for all three platforms are published on GitHub Releases.

## Features

- Search songs, albums, artists, and playlists
- Browse your playlists, Liked Songs, playlists with 2×2 track-art collages, and recently played history
- For You mixes built from your listening history (up to 50 tracks each), with optional AI-curated mixes via the OpenCode API
- Song radio, artist radio, and radio autoplay that keeps playing similar songs when a queue ends
- A Radios section in Your Library that keeps every generated radio station and lets you reopen it later
- AI call history in Settings, labelled by purpose (For You, Radio, Continue playing)
- Queue-based playback through Spotify's Soloist player, downloaded and kept up to date automatically
- Sort and filter playlists
- Command palette (`⌘K` / `Ctrl+K`), tabs, context menus with hover flyouts, and keyboard shortcuts
- System media keys and Now Playing controls (macOS MediaPlayer, Windows SMTC, Linux MPRIS2)
- Album art cached on disk for instant loading
- In-app updates from GitHub Releases

<p align="center">
  <img src="assets/screenshots/your-library.png" width="32%" alt="Your Library">
  <img src="assets/screenshots/for-you.png" width="32%" alt="For You mixes">
  <img src="assets/screenshots/playlist.png" width="32%" alt="Playlist view with now playing">
</p>

## Building from source

Corti is pinned to [Blood 0.0.30](https://github.com/anomalyco/blood/releases/tag/v0.0.30).
On Apple silicon, use Apple Clang 17+ (Xcode 26+) or upstream Clang 18+.
From the repository root, run `blood test` and `blood build`.
The release workflow documents the Windows and Linux build dependencies.

## Windows

Download `Corti-windows-x64.zip` from GitHub Releases, extract it, and run `corti.exe`.
Keep `Corti.ico` beside the executable. Windows may warn that the app is unsigned until a
code-signing certificate is available.

To add a Start Menu shortcut, run `Install-Corti.cmd` from the extracted folder. That copies
Corti to `%LOCALAPPDATA%\Programs\Corti` and creates a **Corti** shortcut.

On Windows, Corti stores settings in `%APPDATA%\Corti\config` and cache files in
`%LOCALAPPDATA%\Corti`. Existing files under `%USERPROFILE%\.config\corti` and
`%USERPROFILE%\.cache\corti` are copied over on first launch.

## Linux requirements

Linux release builds require PipeWire or PulseAudio for Spotify Soloist audio output and a
Vulkan-capable graphics driver for the UI. Building from source needs Clang 19+,
`wgpu-native` v29, and the Wayland/XCB, xkbcommon, FreeType, HarfBuzz, Fontconfig, and
D-Bus (`libdbus-1-dev`) development packages. See the release workflow for the exact Ubuntu
setup.
