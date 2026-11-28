# Oxidecord

A cross-platform native Discord client in Rust, built on [gpui-kit](https://crates.io/crates/gpui-kit)
(gpui plus gpui-component, reached as `gpui_kit::*` and `gpui_kit::component`), talking to Discord through
[twilight](https://github.com/twilight-rs/twilight) (patched to a fork that allows user tokens).

## Discord API reference

Much of what the app uses is undocumented by Discord: user-account gateway opcodes, the
voice gateway, Go Live streams, DAVE, user settings protos. The community userdocs at
<https://docs.discord.food> cover these. Check them before implementing or changing anything
that talks to Discord — payload shapes, opcodes, dispatch fields, close codes — rather than
guessing. Gateway events are under `topics/gateway-events`, voice and stream connections
under `topics/voice-connections`.

When the userdocs don't cover something, or to see exactly what Discord's client sends, check
the datamined client bundle:
<https://raw.githubusercontent.com/Discord-Datamining/Discord-Datamining/master/current.js>
(the raw form of `blob/master/current.js`). It's huge and minified, so don't read it here: launch
a subagent to fetch it into the scratchpad and dig through it, reporting back only the relevant
snippets — payload shapes, endpoint paths, enum values. Use `model: "haiku"` for a plain lookup
(find a string, an endpoint, an enum) and `model: "sonnet"` when it has to trace logic across
the minified code.

## Searching the codebase

If CodeGraph is available (a `.codegraph/` index at the repo root), use it before grep or
reading files to find or understand code. The `codegraph_explore` MCP tool, or
`codegraph explore "<symbols or question>"` from the shell, returns the relevant symbols'
source along with their callers and call paths. Fall back to grep and reading files for what it
doesn't index (configs, docs, themes) or when it isn't set up.

## Commands

```bash
cargo run              # debug build, keeps a console for logging
cargo run --release    # release build, no console
cargo check            # fast type check — prefer this while iterating
cargo fmt
cargo clippy
```

Voice links Opus, built from source, so the build needs CMake and a C compiler. If CMake is
older than the installed Visual Studio, build through Ninja: `CMAKE_GENERATOR=Ninja`.

## Layout

- `src/discord/` — the Discord client: `model/` (app-side types), `rest/` (HTTP calls),
  `gateway/` (live events), `token.rs` (keyring storage). The app's own types are defined
  here rather than using twilight's directly. `model/markdown/` parses Discord's markdown
  once, when a message or embed is converted; mentions stay ids until the view names them.
- `src/screens/home/` — the main screen. `state.rs` owns all state; `data/` mutates it and
  talks to `discord`; `view/` renders it. Both extend `HomeScreen` with inherent methods.
  `view/markdown/` draws parsed markdown. Its `RichText` element exists because gpui text
  can't change font family per run or hold images, so custom emoji are painted into
  placeholder gaps once the text has wrapped.
  Navigation is served from memory, as Discord's client does: every guild's channel list
  comes with the gateway's `READY` (REST only fills in until then, or refreshes a list a
  `CHANNEL_*`/role change made stale), and `history_cache.rs` keeps recently opened
  conversations, drawn at once and merged with the newest page when it lands.
- `src/screens/activity/` — an activity's window. The activity's `discordsays.com` page loads
  top-level in a webview; `shim.js` replaces `window.parent` so the Embedded App SDK's RPC comes
  to the app, which answers it as Discord's client would (`rpc.rs`). Launching, joining and the
  running instances (`EMBEDDED_ACTIVITY_UPDATE_V2`) live in `screens/home/data/activities.rs`.
- `src/platform/` — runtime, http client, prefs, updater, `tray.rs` and `instance.rs`
  (Windows: closing hides to a notification-area icon; a second launch shows the running
  instance instead), `notify/` (desktop notifications as WinRT toasts; which messages
  notify is decided in `screens/home/data/notifications.rs`, by Discord's client rules,
  since the gateway doesn't say), `video/` (inline video playback, decoded by the OS), `capture/` (screen capture and H.264 encoding for
  Go Live, also by the OS), `h264/` (decoding a watched stream, also by the OS), and
  `lottie.rs` (Lottie stickers, rasterized on the CPU by rasterlottie and looped like a GIF).
- `platform/logging.rs` — errors (`log::error!`/`warn!`, gpui's included), panics with a
  backtrace and, on Windows, native crashes as `module+offset` with an `oxidecord.dmp` minidump, appended to `oxidecord.log` beside `prefs.json`; moved to `oxidecord.old.log`
  at startup once past 1 MB. Report failures with `log::error!`, not `eprintln!`, which a
  release build has no console for.
- `platform/prefs.rs` — user preferences persisted to `prefs.json` in the config dir (theme,
  input and output devices, collapsed channel categories and the last open channel per guild). Reads/writes never fail — a bad file
  reads as defaults. Use `prefs::update` to change one field without clobbering the rest; it
  does disk I/O, so call it on discrete events (a pick, a switch), not every frame or toggle.
  Collapsed categories load when a guild is opened and save on channel/guild switches.
- `src/ui/` — theming, settings, dialogs, shared widgets.
- `src/voice/` — songbird/cpal audio engine. `stream/` is Go Live: a second voice
  connection of its own (gateway v8, DAVE via davey, RTP/RTCP over UDP), since songbird
  can't send video. `stream/watch.rs` is the viewer's side of the same connection.
- `themes/` — JSON presets baked into the binary by `build.rs`.

## Threading

gpui's foreground thread is `!Send` and twilight/reqwest need Tokio, so a shared background
runtime lives in `platform/runtime.rs`. `runtime::run` spawns a future onto it and hands
back one gpui can await, so the REST calls in `discord/rest/` are plain `async fn`s that
loaders in `data/` await inside `cx.spawn`. Never block the foreground thread.

## Video playback

`platform/video/` plays video attachments inline. Nothing here ships a codec — Windows
decodes through Media Foundation (`windows.rs`), so hardware acceleration comes free and
there's no redistributable or licensing to carry. `unsupported.rs` is the fallback for other
platforms (AVFoundation and GStreamer would fit the same shape); it returns an error that
sends the UI back to the poster card and its "open externally" action.

- One `VideoPlayer` drives one clip on its own `video-decode` thread: it downloads the
  attachment to a temp file first (a seekable local file makes scrubbing work without
  byte-ranges), opens the speakers, decodes, and reports back over a channel as
  `VideoEvent`s. Dropping it stops the thread, closes the device, and deletes the file.
- Control state is atomics in `Control`, not a lock — the decoder and the audio callback
  both read it, and neither can wait on the UI thread.
- Frames arrive as tightly packed BGRA already scaled to the size they'll be drawn at, which
  is the whole cost argument: a few hundred kilobytes per frame instead of megabytes. Media
  Foundation leaves `RGB32`'s fourth byte at zero, which gpui draws as fully transparent, so
  the backend forces alpha opaque.
- Playback is paced against the output device's clock (`clock.rs`), counting frames actually
  handed to the speakers, so pausing and starving cost nothing. A file with no audio track
  falls back to a wall clock. `output.rs` is a separate cpal stream from `voice/`, with
  shallower buffering.
- Only one clip plays at a time (`HomeScreen::play_video` stops the previous one), and at
  most `MAX_FRAMES_IN_FLIGHT` frames are outstanding to the UI. Every frame occupies a gpui
  sprite atlas slot, so the view must hand the old one back via `window.drop_image` and call
  `frame_consumed` — miss that and the decoder stalls and the atlas leaks.

## Conventions

- Comments explain *why*, not what — non-obvious constraints, workarounds, and the reasoning
  behind a choice. Module-level `//!` docs describe what a module owns. Match that density;
  don't narrate obvious code.
- Home screen state is `pub(super)`; keep it that way.
- Commits: conventional lowercase (`feat:`, `fix:`, `chore:`).
- Run `cargo fmt` and `cargo clippy` before committing.
- `docs/MISSING_FEATURES.md` tracks what the app doesn't do yet. When a feature listed there is
  implemented, delete its row; when one is only partly done, update its status and notes.
- `docs/CODE_DEBT.md` tracks gaps left in code that already shipped: shortcuts, missing edge
  cases, known bugs, hacks, TODOs. Whenever you finish work and leave such a gap, add an entry
  under the feature's name (create the heading if it isn't there) saying what's missing and
  where (`path:line`). When you close a gap, delete its entry. Features the app lacks entirely
  belong in `docs/MISSING_FEATURES.md` instead.

## UI work

Use the `gpui-kit` skill (`.claude/skills/`) when building UI — component APIs and the coding
guides live there — and `gpui-kit-design-guides` for layout, spacing and copy. The skills track
gpui-kit's `main` branch, so check a signature against the pinned crate's source before relying
on it. Prefer existing gpui-component widgets over hand-rolled elements, and
theme colors (`cx.theme()`) over literals.
