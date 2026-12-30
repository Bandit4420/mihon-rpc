# mihon-rpc

A minimal-resource **Rust** Discord Rich Presence tool for **Mihon** that:

- **Runs only when Mihon is open** — stays completely disconnected from Discord while Mihon is closed, connects lazily when you enter `ReaderActivity`, updates live on chapter/page changes, and clears + disconnects the moment you close or exit Mihon.
- **No localhost server required** — the default `mihon-rpc` / `mihon-rpc watch` mode monitors Mihon directly with zero open ports.
- **Works even when Discord is switched off** — defaults to `transport = "auto"` (`headless` → `gateway` fallback → desktop `ipc`).
- **Works with unmodified Mihon** — reads Mihon's exact `tachiyomi.db` (both modern 2026 schema and legacy Tachiyomi/fork schema) when root/`run-as` is available, and falls back automatically to non-root `uiautomator dump` XML parsing via ADB or Shizuku (`rish`).

## Output Layout

```text
┌──────────────────────────────────────────────────────────────┐
│ Watching Reading in Mihon                                    │
│                                                              │
│ ┌────────┐  Chainsmoker Cat — Nyan Nyan Factory              │
│ │ Cover  │  Chapter 30 • Page 2/4                            │
│ │   [み] │  ▶ 0:05                                           │
│ └────────┘                                                   │
└──────────────────────────────────────────────────────────────┘
```

- **Activity type**: `Watching` (`3`) for the green TV icon and live elapsed timer (configurable: `watching`, `playing`, `listening`, `competing`).
- **Header**: `Watching Reading in Mihon` (configurable in `config.toml`).
- **Details**: `<Title> — <Author>` (auto-fetched from AniList with MangaDex backfill if missing; skips translator/letterer/editor roles).
- **State**: `Chapter <N> • Page <current>/<total>`.
- **Large / Small images**: Manga cover art + Mihon circular `み` badge (`https://avatars.githubusercontent.com/u/156513628?s=280&v=4` by default, or your own Discord asset key).
- **NSFW filter**: Enabled by default (`block_nsfw = true`). Checks Mihon's `remote_content_rating >= 3` (`Adults`), manga genres, blocked source/title patterns, and AniList/MangaDex `isAdult`. Clears prior presence automatically if triggered.

## Minimal Resource Usage

- **Release binary**: **~2.9 MB** (`opt-level = "z"`, `lto = true`, `codegen-units = 1`, `panic = "abort"`, `strip = true`, `rustls` with no OpenSSL).
- **Runtime RAM (RSS)**: **~2.9 MiB idle** (disconnected from Discord while Mihon is closed), **~3.6 MiB** during active reading + TLS metadata lookup.
- **Single-threaded Tokio runtime** (`rt` only — no thread-pool overhead).
- **Zero idle traffic**: Discord transport is disconnected while Mihon is closed; Headless Sessions only refresh every 10 minutes while actively reading (20-minute server TTL).
- **Bounded memory caches**: Metadata and external-asset caches are strictly capped (default 128 entries).

## Automatic Transport Fallback (`transport = "auto"`)

| Priority | Transport | Discord open needed? | How it works |
| --- | --- | --- | --- |
| 1 | `headless` | **No** | Discord Headless Sessions REST API (`/users/@me/headless-sessions`). Lowest RAM/battery, no idle WebSocket. |
| 2 | `gateway` | **No** | If Headless Sessions returns `401`/`403` (missing `activities.write`), automatically falls back to Discord Gateway WebSocket (`sdk.social_layer_presence`) and disconnects when Mihon closes. |
| 3 | `ipc` | Yes (desktop) | If no OAuth2 tokens exist yet, falls back to local `discord-ipc-0..9` Unix socket. |
| — | `dry-run` | No | Prints ASCII card preview for local testing. |

Authentication uses official **Discord OAuth2 PKCE (S256)** with `openid sdk.social_layer_presence` — never raw user tokens or self-bots.

## Automatic Mihon Reading Detection

`mihon-rpc watch` works across both **desktop + phone** and **Termux directly on Android**:

| Backend (`--shell`) | Use case | Extraction (`--source auto`) |
| --- | --- | --- |
| `adb` | Linux/macOS/Windows via USB or Wireless ADB | `tachiyomi.db` (if rooted / debuggable `run-as`), else `uiautomator dump` XML |
| `rish` | Termux on Android via Shizuku (no root!) | `uiautomator dump` XML (keeps title/chapter across page turns when toolbar hides) |
| `su` | Termux on rooted Android | Direct read-only query of `tachiyomi.db` (exact title, author, cover, source, chapter, page, `ContentRating`) |

Supported packages out of the box: `app.mihon`, `app.mihon.debug`, `app.mihon.foss`, `eu.kanade.tachiyomi`, `eu.kanade.tachiyomi.sy`, `eu.kanade.tachiyomi.j2k`, `app.komikku`.

### Database Schema Compatibility
Queries are verified against upstream `mihonapp/mihon` (`tachiyomi.db`):
- **Modern Mihon schema**: `manga`, `chapter`, `history`, `source` (including `remote_content_rating`).
- **Legacy Tachiyomi / fork schema**: `mangas`, `chapters`, `history`.

## Quick Start

### 1. Build

```bash
cargo build --release
# Binary: ./target/release/mihon-rpc
```

Preview the card immediately (no setup needed):

```bash
./target/release/mihon-rpc demo
./target/release/mihon-rpc demo --json
```

### 2. Create a Discord Application

1. Open https://discord.com/developers/applications and create an app.
2. Under **OAuth2**:
   - Enable **Public Client** (enables PKCE without a `client_secret`).
   - Add redirect URI: `http://127.0.0.1:8765/callback` (used **only once** during `mihon-rpc auth`).
3. Copy the **Application / Client ID**.

### 3. Configure & Authorize

```bash
./target/release/mihon-rpc init
# Edit ~/.config/mihon-rpc/config.toml and set discord.client_id = "YOUR_APP_ID"
# (See config.example.toml for every option explained.)

./target/release/mihon-rpc auth
# Headless / Termux:
./target/release/mihon-rpc auth --manual
```

Tokens are saved with `0600` permissions in `~/.config/mihon-rpc/tokens.json` and auto-refreshed before expiry.

### 4. Run (Default Lifecycle Watch Mode — No Localhost Server)

```bash
./target/release/mihon-rpc
# Equivalent to:
./target/release/mihon-rpc watch

# Optional flags:
./target/release/mihon-rpc watch --shell adb        # or rish / su / auto
./target/release/mihon-rpc watch --source ui        # or db / auto
./target/release/mihon-rpc watch --serial DEVICE_ID
./target/release/mihon-rpc watch --keep-in-app      # keep presence while browsing library
```

Check setup and device connectivity anytime:

```bash
./target/release/mihon-rpc status
```

### Termux (On-Device Android)

```bash
bash scripts/install-termux.sh
```

### Optional Desktop Background Unit

Copy `target/release/mihon-rpc` to `~/.local/bin/mihon-rpc` and install `contrib/mihon-rpc.service` to `~/.config/systemd/user/`.

### Optional Webhook Server

If you prefer pushing events from Tasker / MacroDroid / a custom Mihon fork instead of `watch`, the optional HTTP API is still available via `mihon-rpc serve` (`POST /presence`, `POST /clear`, `GET /status`, `GET /health`).

## Android app (experimental)

An installable app built on the same Rust core lives in [`android/`](android/).
No Termux, ADB or Shizuku: it reads Mihon's reader through an accessibility
service. It has not been run on a phone yet; see [ANTIGRAVITY.md](ANTIGRAVITY.md).

## Tests

```bash
cargo test
```

## License

MIT
