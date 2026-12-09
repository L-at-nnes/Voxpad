# Architecture

Voxpad is a single native Rust program. The interface is written in [Slint](https://slint.dev/) and rendered by its software renderer, so there is no web view and no GPU context: memory use stays small and idle is free. The Rust core owns audio, hotkeys and persistence.

```
┌───────────────────────────── ui/*.slint ────────────────────────────┐
│  views, widgets, theme      Store (properties)   Actions (callbacks) │
└───────────────────────────────┬──────────────────────▲──────────────┘
                 models, props  │                      │  callbacks
┌───────────────────────────────▼──────────────────────┴──────────────┐
│  src/ui/session.rs   the glue: state, models, one handler per action │
└───────────────┬──────────────────────────────────────▲──────────────┘
   plain calls  │  (commands/*)                        │  Event (Ctx)
┌───────────────▼──────────────────────────────────────┴──────────────┐
│  core   audio/   hotkeys/   player.rs   config.rs   state.rs   ...   │
└──────────────────────────────────────────────────────────────────────┘
```

## Rust (`src/`)

| Path | Role |
|---|---|
| `main.rs`, `lib.rs` | Entry point and module list; logging to `data/voxpad.log`. |
| `ui/mod.rs` | Builds the core, restores the window geometry, wires the tray and the close handler, runs the event loop. |
| `ui/session.rs` | The session. Holds the UI state (active board, filter, selection, search, view), turns the library into Slint models, and handles every action of the interface. Blocking work (imports, device scans, VB-Cable) runs on background threads and comes back through `invoke_from_event_loop`. |
| `ui/convert.rs` | Pure helpers: colors from names, initials, durations. |
| `ui/headless.rs`, `ui/demo.rs` | A windowless platform for tests and screenshots, and a made-up library to display. |
| `ctx.rs` | `Ctx`: the shared handle (state, audio engine, hotkeys) and the `Event` channel from the core to the UI (`SoundPlayed`, `SoundProgress`, `SoundFinished`, `SoundStopped`, `HotkeyReceived`, `Error`, ...). |
| `commands/` | Plain functions the session calls, one module per concern (`boards`, `sounds`, `settings`, `hotkeys`, `system`, `windows_audio`). |
| `player.rs` | Pure per-board playback bookkeeping: queue, history, shuffle, play all. Unit tested, no audio. |
| `audio/engine.rs` | Playback. Decodes with [symphonia](https://github.com/pdeljanov/Symphonia), outputs with [cpal](https://github.com/RustAudio/cpal) to the default device and any extra ones through one stream per device that stays open for the whole session (sounds are mixed into it, nothing is opened per play), handles fades, pause, seek, loop and loudness normalization. |
| `audio/live.rs` | Live mode. Records the default output device in loopback (cpal opens an output as an input on WASAPI) and writes it to each extra output. Each source (the device, or one program) has a short buffer per target that resamples between the two clocks and never lets a delay build up; a target plays the sum of its sources. With programs left out, a thread follows the programs that make sound and records each but the excluded ones, and never this app: its process plays the relay, so recording it would loop the sound back. When the whole device is recorded, the engine skips the targets for its own sounds, which already come through; with programs left out it plays them on the targets itself. Unit tested; the device parts need a real sound card. |
| `audio/apps.rs`, `audio/process_capture.rs` | The running programs and the audio sessions of the default device (Core Audio, ToolHelp), and Windows' per-process loopback (`ActivateAudioInterfaceAsync`, whose completion handler is a hand-written COM object because the `windows` crate cannot generate it). Which processes to record, skipping children of a recorded process and any process whose tree holds this app or an excluded program, is pure and tested. |
| `audio/analyze.rs`, `audio/devices.rs`, `audio/winsound.rs` | Duration and loudness measurement, device enumeration, Windows Core Audio plumbing for the VB-Cable setup. |
| `hotkeys/` | `manager.rs` is the platform-independent matching and capture state machine; `windows.rs` feeds it from a low-level keyboard hook, `stub_platform.rs` covers other platforms. |
| `metadata.rs`, `covers.rs` | Audio tags ([lofty](https://github.com/Serial-ATA/lofty-rs)); cover banners and thumbnails under `data/covers/<board id>/`. |
| `models.rs`, `config.rs`, `state.rs` | Serializable types, atomic load/save of `data/config.json`, and the shared state with poison-tolerant locks. |
| `single_instance.rs` | One running copy: a second launch raises the first window. |

## Interface (`ui/`)

| File | Role |
|---|---|
| `theme.slint` | The `Theme` global: flat colors, radii, sizes. Change the look here. |
| `icons.slint` | Path-based icon set. |
| `widgets.slint` | `VxButton`, `IconButton`, `VxSwitch`, `VxSlider`, `VxInput`, `Chip`, `Modal`. |
| `store.slint` | The data contract: structs, the `Store` global (what to show) and the `Actions` global (what the user did). |
| `rails.slint`, `library.slint`, `inspector.slint`, `playbar.slint`, `dialogs.slint` | The board and tag rails, the sound area (cards, list, albums), the inspector, the playback bar and the dialogs. |
| `app.slint` | `MainWindow` and the tray icon. |

## Conventions worth knowing

- **Portable state.** Everything the app writes lives in `data/` next to the executable. Do not add files elsewhere, and avoid registry writes beyond the opt-in startup entry.
- **Never block the trigger path.** Click or keypress to sound is the core experience; do not add work to it, and never decode on the hotkey hook thread.
- **Idle is free.** No polling and no animation loops while nothing is playing.
- **New action.** Declare a callback in `Actions` (`store.slint`), call it from the view, handle it with `on!` in `session.rs`, and cover it in `tests/ui_smoke.rs`.
