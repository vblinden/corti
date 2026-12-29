# Corti

A small native macOS client for Spotify, written in [Blood](https://blood-lang.org/): search the
catalogue and play tracks inside Corti itself. Playback runs through
[Soloist](https://github.com/spotify/soloist) — Spotify's own official headless player — started
for you by the `corti-engine` sidecar, so **the Spotify desktop app is not required**, and
accounts created after Spotify retired the legacy eSDK v1 audio-key path (which broke every
librespot-based player for newer accounts) play normally.

![Corti showing search results](docs/corti-results.png)

## What it does

- **Search** Spotify tracks through the official Web API (`GET /v1/search?type=track`, paged
  10-at-a-time for Personal-tier apps), with real album art in the results.
- **Play** any result through Soloist, via `corti-engine`. Clicking a row queues the whole result
  list so next / previous work. The now-playing bar shows the track's album art too.
- **Now playing card**: track, artist, previous / play-pause / next, a **volume slider**
  (drag/click; Soloist `set_volume`), and a **seekable progress bar** — press or drag anywhere
  on the bar to jump to that position (Soloist `seek`), with elapsed / total time refreshed
  every second.
- **OpenCode-style chrome**: a gray titlebar over a rounded black content shell, with a search
  icon before the tabs that opens a **command palette** (Cmd+K): type to search Spotify songs
  live, match your playlists (including Liked Songs), and filter commands — Enter plays the
  first song / opens the first playlist / runs the first command; selecting a song opens its
  results as a tab.
- **Tabs across the titlebar** (OpenCode tab-strip look: active tab a raised gray pill, inactive
  tabs muted until hover): **Search**, **Playlists** and **History**.
  - **Playlists**: connects your Spotify account once (Authorization Code + PKCE, via the
    engine's loopback redirect listener; add the Redirect URI from `~/.config/corti/config` —
    default `http://127.0.0.1:8898/login` — to your Spotify app), then lists your playlists
    (track counts from the 2026 API's `items.total`) with a **Liked Songs** entry at the top
    backed by `/v1/me/tracks` (needs `user-library-read`; older tokens get a Reconnect prompt).
    Opening a playlist lists its tracks for playback. The user token is saved to
    `~/.cache/corti/user_token.json`; playlist/track fetches run on the background worker.
  - **History**: every track you play is remembered (newest first, deduplicated, capped at
    100) and persisted to `~/.cache/corti/history.json`; click an entry to play it again.
- **Blood theme by default in dev**: the UI uses `#cf1020` crimson (`Palette.blood`) instead
  of Spotify green; set `CORTI_THEME=green` to switch back.
- **Onboarding wizard**: a four-step checklist (app credentials → Soloist key → Soloist player →
  pairing) that detects each step's real state, opens Spotify's pages for you, can download and
  install Soloist itself, and advances live as you fix things. Pairing is picking "Corti" in
  Spotify's device picker once; the session is remembered in Soloist's data directory afterwards.

![Corti sign-in card](docs/corti-signin.png)

## Stack

| Part | What |
|---|---|
| UI | Blood's own native toolkit [`pkg/ui`](https://github.com/anomalyco/blood/tree/dev/pkg/ui) — real GPU-rendered macOS windows, keyboard focus, text fields, accessibility |
| Search | Blood + [`pkg/http`](https://github.com/anomalyco/blood/tree/dev/pkg/http) + `std.json`: Client Credentials token then `GET /v1/search` |
| Playback | `engine/` — a Rust sidecar (`corti-engine`) that spawns the official Soloist binary and drives it over its local WebSocket API; Soloist streams the audio itself to the default CoreAudio output |
| App ↔ engine | tiny HTTP/1.1 JSON API on 127.0.0.1 with an ephemeral port, written to `~/.cache/corti/engine.addr` |

[Rune](https://github.com/anomalyco/rune) is a Rust UI framework and has no Blood binding, so the UI
uses Blood's `pkg/ui`. The Rust in this project is only the Soloist sidecar.

## Requirements

- macOS 15+ on Apple Silicon and Xcode Command Line Tools 16.3+ (for `pkg/ui`). Soloist's Mac
  build is Apple Silicon only, which matches.
- Blood `0.0.26` (`blood --version`).
- Rust (`cargo`) to build the engine once.
- A **Spotify Premium** account — needed to set up Soloist (generate its API key) and for
  lossless audio. Once Soloist is set up, other account types can connect to it as a device.
- A free **Spotify developer app** (Client ID + Secret) for the Web API search.
- The **Soloist binary** for Apple Silicon Macs. It is not bundled with Corti: Spotify asks
  installers to fetch it from their servers (the wizard's Download button does exactly that, on
  your click, into `~/.cache/corti/soloist-bin`), builds expire 90 days after release, and each
  user generates their own API key.

## Setup

### 1. Build Corti and the player engine (once)

```sh
cargo build --release --manifest-path engine/Cargo.toml
blood build -o .build/corti
# or just: blood run
```

### 2. Run Corti and follow the onboarding wizard

```sh
./.build/corti                  # or: blood run
```

> The experimental Rust/Rune port lives in `ui/` (not the primary app).

First launch shows the onboarding wizard — four live steps, ticking themselves off as you
complete them (no restart needed between steps):

1. **Spotify app credentials** — the wizard's button opens the
   [developer dashboard](https://developer.spotify.com/dashboard); create an app with **Web
   API** selected (no redirect URI needed — search uses a Client Credentials token), then paste
   its Client ID and Secret into the wizard's fields and click **Save keys**. Or skip the
   fields and edit `~/.config/corti/config` by hand — the wizard re-reads the file every
   second and adopts changes live.
2. **Soloist API key** — the button opens
   [developer.spotify.com/dashboard/soloist](https://developer.spotify.com/dashboard/soloist);
   generate a key (Premium account, keep it private) and paste it into the wizard.
3. **Soloist player** — if no Soloist binary is found, **Download Soloist** fetches the official
   Apple Silicon build from Spotify's CDN and unpacks it into `~/.cache/corti/soloist-bin`
   (the click is the consent; Spotify asks installers to download from their servers rather
   than redistribute the binary). Alternatively install it yourself from the
   [downloads page](https://developer.spotify.com/documentation/soloist/reference/downloads-and-updates)
   and set `soloist_path` in the config, or put `soloist` on your PATH. The wizard shows the
   installed build's version and expiry countdown from the engine's status.
4. **Pair in Spotify** — the engine starts Soloist daemon-style, saves your API key into its
   data dir (`soloist setup-api-key`, via stdin), and waits. Open Spotify on your phone or a
   computer on the same network (the wizard's button opens the desktop app), tap **Devices**,
   and pick **Corti** — that one selection signs Soloist in, the wizard flips to the catalogue
   by itself, and Soloist remembers the session for later launches.

Saving keys in the wizard (or editing the file) updates the running engine's settings in place:
the player layer re-reads the config and restarts the engine only when the Soloist settings
actually changed.

The config file the wizard writes (`chmod 600` recommended):

```ini
client_id=your-client-id
client_secret=your-client-secret
soloist_api_key=your-soloist-key
soloist_path=/Users/you/.cache/corti/soloist-bin/soloist
soloist_device=Corti
```

`soloist_path` is optional if `soloist` is on your PATH; `soloist_device` defaults to `Corti`.
Environment variables win over the file: `SPOTIFY_CLIENT_ID`, `SPOTIFY_CLIENT_SECRET`,
`SOLOIST_API_KEY`, plus `CORTI_ENGINE` / `CORTI_SOLOIST` for the engine / Soloist binaries.
Builds expire 90 days after release; when Soloist refuses to start because yours expired,
delete the installed binary (e.g. `~/.cache/corti/soloist-bin/soloist`) and the wizard's
Download button comes back.

Corti looks for the engine in `CORTI_ENGINE`, then `./engine/target/release/corti-engine`,
`./engine/target/debug/corti-engine`, then `corti-engine` beside the Corti binary. When the
window closes Corti asks the engine to shut down (the engine also stops Soloist); an orphaned
engine exits after 15 idle minutes, taking Soloist with it.

### Development launches: icon or terminal logs

`blood run` execs a bare binary from Blood's cache, so macOS shows a generic Dock icon (Blood's
shell has no app-icon API, and the package manifest has no macOS icon field). For the real
icon during development use `./scripts/dev.sh`: it builds both binaries, refreshes
`.build/Corti.app` (binary + engine sidecar beside it + `docs/AppIcon.icns` + Info.plist),
restarts any running bundle instance, and opens the bundle — Dock/⌘Tab/Finder all show the
blood-dripping icon. Trade-off: bundled launches have no terminal attached (app debug output
goes nowhere; the engine log file still captures Soloist/engine lines). Quitting via the
window close button or Cmd+Q shuts engine+Soloist down cleanly; killing the app with
SIGTERM/Ctrl-C bypasses that cleanup (pre-existing: the engine then exits on its 15-minute
idle timeout, or the next launch simply reuses it).

| Key | Action |
|---|---|
| `Cmd+F` | focus the search field |
| `Enter` (in the field) | run the search |
| `Esc` / window close | quit (stops playback, shuts the engine and Soloist down) |

## Demo mode and screenshots

No credentials or Soloist needed — `CORTI_DEMO` seeds the screens with sample data:

```sh
CORTI_DEMO=1 ./.build/corti          # results screen (1 is an alias for `results`)
CORTI_DEMO=welcome ./.build/corti    # first-run setup card
CORTI_DEMO=signin ./.build/corti     # connect card
CORTI_DEMO=signingin ./.build/corti  # "Waiting for Spotify…"
CORTI_DEMO=ready ./.build/corti      # empty catalogue prompt
CORTI_DEMO=empty ./.build/corti      # "no tracks found"
CORTI_DEMO=failed ./.build/corti     # search error card
```

`pkg/ui`'s macOS shell renders the real UI offscreen (no window, no focus needed):

```sh
CORTI_DEMO=1 ./.build/corti --headless-render docs/corti-results.png --frames 8
```

That is how the screenshots above were produced.

## How it works

```
src/
  main.blood        entry: provide ui.WindowHost, http.Client.Host, player.Player.Engine; run the Runner
  app.blood         State, Msg, update() and the entire draw() tree
  theme.blood       Palette (near-black chrome, Spotify green accent)
  spotify.blood     Web API client: fetch_token (Client Credentials), search_tracks (paged 10×3)
  search_worker.blood  background search worker: `SearchWorker` service + forked loop task
  config.blood      ~/.config/corti/config parsing (incl. Soloist settings), env overrides, engine paths
  player.blood      `service Player` + `Player.Engine` layer; snapshot_from_status mapping
  engine.blood      corti-engine sidecar client: find/spawn it, localhost JSON requests
  format.blood      format_duration, truncate
  sample.blood      CORTI_DEMO sample state
  *_tests.blood     60 headless tests

engine/
  Cargo.toml        tokio, tokio-tungstenite, futures-util, serde
  src/main.rs       corti-engine: HTTP/JSON API, Soloist child process, WebSocket client, playback events
```

### App flow

- `boot()` loads credentials. Without them the app shows the setup card and never starts the
  engine. With them it asks `player.Player.snapshot()` for the account/playback state.
- `Player.Engine` calls `engine.status(cfg)`, which finds the engine via its port file, health
  checks it, and otherwise spawns `corti-engine` detached with `--port-file`, `--cache-dir`,
  `--log-file`, `--soloist-path`, `--soloist-api-key` and `--soloist-device-name` as configured,
  and waits (up to 8 s) for the port file to appear.
- Localhost HTTP runs through a scoped `http.ClientFetch { allow_http: true, allow_private_ips:
  true }`; the app's normal `http.Client` stays fail-closed for public HTTPS.
- `update` keeps the screens in sync with the account: credentials missing or Soloist not
  signed in → onboarding wizard (welcome/connect phases render the same live step checklist),
  ready → catalogue/results. `Tick` (every 1 s) re-reads the config file while the wizard is
  up (adopting hand edits via `Player.reconfigure`, which swaps the engine settings cell and
  restarts a live engine only when they changed) and refreshes the player snapshot, so picking
  Corti in Spotify's device picker — or fixing the config in an editor — advances the wizard
  by itself. Wizard actions: credential fields + **Save keys** (writes the config file, then
  reconfigures), **Download Soloist** (curl + tar from Spotify's CDN into
  `~/.cache/corti/soloist-bin`, then reconfigures), and buttons opening the dashboard, the
  Soloist key page, and the Spotify desktop app (`/usr/bin/open`, detached).
- Clicking row *i* calls `Player.play_tracks(uris_of_all_results, i)`; the engine plays that
  track through Soloist and enqueues the remaining results after it, so next/previous move
  through Soloist's queue.
- **Search never blocks the UI thread.** `main` forks a long-lived worker loop
  (`search_worker_loop`, on `PoolTasks` threads via the `http.Client.Host` bundle) inside a
  scope wrapping the runner loop. Enter calls `SearchWorker.start` (channel send + generation
  bump, returns immediately, "Searching…" notice); the loop owns the app-token cache, fetches/
  refreshes the token, pages search results 10-at-a-time, retries once on a 401, and publishes
  the outcome to a shared slot if its generation is still current. `SearchPoll` messages
  (30 ms `Cmds.after` timer, plus the 1 s tick as backstop) poll the slot and apply results —
  superseded searches are discarded by generation, and queued stale commands are skipped
  before any HTTP. On window close the scope closes the channel and joins the worker.
  Album art rides the same worker: after publishing search results it preloads each track's
  smallest ≥64px album image (fetch + decode to RGBA via `pkg/image`) as follow-up outcomes,
  and now-playing art (from Soloist cover events via the engine's `/status`) is fetched on
  track change. The app queues decoded pixels and `main` uploads them to textures between
  runner turns (`drain_art_uploads`, host handle from `Runner.window_handle`); rows/bar show
  real art rounded-corner clipped once uploaded, generated color tile until then. Artwork is
  also cached on disk (`~/.cache/corti/art/<track-id>-<fnv1a(uri|url)>.img`, encoded bytes):
  the worker checks the cache before any network fetch and writes successful fetches, so
  repeat searches and later launches skip the CDN entirely. Textures themselves are in-memory
  per session (re-uploaded from the disk cache on each launch); Soloist keeps its own separate
  audio playback cache (capped at 2048 MB via `--cache-size`, hashed encrypted segment files
  under `~/.cache/corti/engine/soloist-cache/` — replays hit disk, but these are not playable
  files and Soloist has no offline-download mode, so true offline playback still needs the
  official Spotify app's Downloads). No eviction yet for the art cache — it grows by one small
  file per track viewed; delete either cache directory to clear it.

### corti-engine HTTP API

| Request | Does |
|---|---|
| `GET /status` | `{auth, error, playback, uri, name, artist, album, duration_ms, position_ms}` — `auth` is `needs_login` / `connecting` / `ready` / `error` |
| `POST /login` | re-asks Soloist for its auth state (sign-in itself is the device-picker selection) |
| `POST /play` | body `{"uris": ["spotify:track:…", …], "start": 0}`: play `uris[start]` and queue the rest |
| `POST /pause` `/resume` `/toggle` `/next` `/previous` `/stop` | transport (`stop` is pause + seek to 0; Soloist has no stop command) |
| `POST /seek` | body `{"position_ms": N}` → Soloist `seek` |
| `POST /volume` | body `{"volume": 0-100}` → Soloist `set_volume` (status mirrors `volume`) |
| `POST /oauth/arm` / `GET /oauth/result` / `POST /oauth/clear` | Playlists OAuth loopback redirect capture (`{"port": 8898}`) |
| `POST /shutdown` | exit (deactivates and stops Soloist first) |

Inside the engine: it checks `soloist --version`, saves a configured API key with
`soloist setup-api-key` (stdin, so the key stays out of Soloist's command line), then spawns
`soloist --device-name <name> --integrator-name corti --data-dir ~/.cache/corti/engine/soloist
--cache-dir … --cache-size 2048 --ws 127.0.0.1:0`. It reads `ws.addr`/`ws.port` from the data
dir, connects to the WebSocket API, and maps Soloist's events onto the status above:
`auth_state` drives ready/needs-login, `playback_state`/`track_changed` carry the track name,
artists, album and duration, and `position_sync` anchors are interpolated so the progress line
advances smoothly between events. Soloist's stdout/stderr are forwarded to
`~/.cache/corti/engine.log`; its most recent lines explain early exits (missing binary, unsaved
API key, expired build) in the `error` field of `/status`. Because Soloist appears as a normal
Spotify Connect device, playback started from a phone or the desktop app shows up in Corti too.

## Tests

```sh
blood test                 # 60 tests, offline (HTTP stub, recording player/worker, headless ui.Scene)
blood lint                 # 0 findings
blood check
cargo build --release --manifest-path engine/Cargo.toml
```

What the Blood tests cover: token + search request shapes and URL encoding, artist joining, API/
OAuth/decode/network error messages, token expiry, config parsing (including Soloist settings
and the `SOLOIST_API_KEY` override) and env override over `MemFs` + `Env.Test`, engine-status →
snapshot mapping, engine address parsing, duration/truncate formatting, and headless UI runs
that type `daft` with `Cmd+F` + Enter, search with a stubbed HTTP client, click a result row
(asserting the whole 5-track queue and start index reach the player), press the transport
buttons, shut the engine down on Quit, go through the connect card → ready transition, report
engine failures on the connect card / notice line, draw every screen, track wizard step state
from config + snapshot, save wizard keys to the config file (and reconfigure the player), and
adopt a config file edited externally on the next tick. Search is covered at both levels: app
tests drive the recording worker (Enter starts a background search without blocking; poll
applies results / surfaces API errors), and `search_worker_tests.blood` runs the real
`SearchWorker.Live` loop forked under deterministic tasks against stubbed HTTP (token fetch +
paged search + outcome through the channel/slot). Album-art coverage: search decode picks the
smallest ≥64px image, snapshot mapping carries `art_url`, artwork outcomes queue pixels for
upload and clear pending marks, now-playing art triggers exactly one deduplicated fetch, and
the disk cache is covered end-to-end (fetch → write → offline hit with the route cleared).

The engine was additionally verified live: it builds with `cargo build --release`; against the
real Soloist binary a missing binary and a missing API key surface as clear `/status` errors
(with download/key-setup instructions), and with a (throwaway) key saved it starts Soloist,
connects to its WebSocket API, reports `needs_login`, rejects play with pairing instructions,
and stops Soloist on shutdown. The full play/pause/next/previous/status flow was verified
against a mock Soloist speaking the documented WebSocket protocol. A real playback session
needs your Premium account paired from the Spotify app, so that last hop is yours to try.

## Current limits and good next steps

- **Soloist is an external, per-user binary.** Corti never bundles it; the wizard downloads the
  official build from Spotify's CDN only when you click Download, into
  `~/.cache/corti/soloist-bin`, and each user generates their own API key. Builds expire 90 days
  after release — the wizard shows the countdown from the engine status, and deleting the
  binary brings the Download button back. The API key sits in `~/.config/corti/config`
  (chmod 600 recommended), typed into the wizard, or in `SOLOIST_API_KEY`; the engine passes it
  to Corti's own process list as an argument, after which Soloist only ever sees it via
  `setup-api-key` stdin. The wizard's download runs synchronously in `update` (the window
  waits a few seconds for ~11 MB), like search.
- **Pairing is Spotify's device picker.** First run needs the Spotify app on the same network;
  there is no in-app browser sign-in anymore, and "log in" in the wizard means the engine
  re-checking Soloist's session while you pick the device. Soloist's WebSocket API has no
  authentication of its own, so the engine only ever binds it to loopback.
- **Previous means Soloist's previous.** The engine queues the tracks after the clicked one, so
  next walks the results; previous goes to whatever Soloist played before (and restarts the
  track at the start of the queue). There is no gapless playback, shuffle/repeat UI or seek in
  the app yet.
- **Queue is the visible results**, capped at 30 tracks (or the open playlist's first 300
  tracks); no album browsing yet. Playlists need the Redirect URI registered on your Spotify
  app and a user token (refresh supported; re-connect from the Playlists tab if Spotify
  revokes it). Album art is real (Web API images for results, Soloist cover events for
  now-playing) with the generated color tile as placeholder until each image lands; failed
  fetches keep the tile.
  Textures are uploaded between runner turns and never released within a session, so a long
  session browsing many searches accumulates GPU textures.
- **macOS only**, Apple Silicon: Soloist has no Intel Mac build, and the app is only tested on
  Apple Silicon anyway.
- Blood's TLS and crypto (used by `pkg/http`) are pre-alpha and unaudited; fine for a personal
  client, not something to ship commercially as-is.
