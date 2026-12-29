<h1 align="center">
  <img src="assets/logo-rounded.png" width="96" alt="Corti" align="absmiddle">
  Corti
</h1>

A minimalist native macOS Spotify client rewritten in [Blood](https://blood-lang.org), with a fast Metal UI, Spotify search and playlists, queued playback through Soloist, playlist sorting, disk-cached album art, and macOS Now Playing / media-key support.

Corti is intentionally lightweight: on Apple Silicon it idles around **80–100 MB of RAM** (plus roughly **30 MB** for Soloist) and uses about **1–2% CPU** while playing.

Compared with the official Spotify desktop app on the same machine (measured live):

| | Corti + Soloist | Spotify Desktop |
|---|---:|---:|
| Memory | **~115–120 MB** | ~1.1 GB |
| CPU | **~1–2%** | ~3–4% idle, spiking to ~15% |
| Processes | **2** | 7 |

<p align="center">
  <img src="assets/screenshot.png" width="720" alt="Corti screenshot">
</p>

**Super pre-alpha.**
