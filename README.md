<h1 align="center">
  <img src="assets/logo-rounded.png" width="96" alt="Corti" align="absmiddle">
  Corti
</h1>

<p align="center"><strong>Super pre-alpha.</strong></p>

A minimalist native macOS and Windows Spotify client rewritten in [Blood](https://blood-lang.org), with a fast native UI (Metal on macOS, Direct3D 12 on Windows), Spotify search and playlists, queued playback through Soloist, playlist sorting, disk-cached album art, and system media controls (Now Playing / media keys) on macOS and Windows.

The Playlists view includes **For You** mixes built from your Spotify top tracks, recently played tracks, and Corti history. You can optionally connect the **OpenCode API** in Settings (`⌘,`) to curate extra mixes with a cheap AI model.

Corti checks GitHub Releases on launch (and periodically while open): when a newer tagged version is published, an **Update** button appears in the titlebar and installs it with a restart. The Settings page (`⌘,` or **Settings** in `⌘K`) shows the current version and lets you check for updates manually; **Check for updates** is also in the command palette.

Corti is intentionally lightweight: on Apple Silicon it idles around **80–100 MB of RAM** (plus roughly **30 MB** for Soloist) and uses about **1–2% CPU** while playing. By comparison, the official Spotify desktop app measured live on the same machine used about **1.1 GB of RAM** across 7 processes and **3–4% CPU** at idle (spiking to around 15% while the UI was busy).

## Windows

Windows 10/11 x64 builds ship as `Corti-windows-x64.zip` beside the macOS `Corti.app.zip` on the GitHub release. Unzip it and run `corti.exe` (`Corti.ico` is included for a desktop shortcut). The Windows build uses `Ctrl` instead of `⌘` for shortcuts, downloads the official Windows x64 Soloist archive from Settings, and can self-update from the titlebar button.

Windows media keys, the volume/media flyout, and Now Playing metadata (title, artist, album, artwork, progress and seek) use the Windows System Media Transport Controls. Config and cache live under `%USERPROFILE%\.config\corti\config` and `%USERPROFILE%\.cache\corti`.

<p align="center">
  <img src="assets/screenshot.png" width="720" alt="Corti screenshot">
</p>
