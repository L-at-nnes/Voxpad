<p align="center">
  <img src="assets/icon.png" alt="Voxpad" width="112">
</p>

<h1 align="center">Voxpad</h1>

<p align="center">
  A fast, local soundboard for voice chat.<br>
  Organize clips into boards, fire them with a click or a global hotkey, and let your friends hear them.
</p>

<p align="center">
  <a href="https://github.com/L-at-nnes/Voxpad/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/L-at-nnes/Voxpad?style=flat-square&color=c026a8"></a>
  <a href="https://github.com/L-at-nnes/Voxpad/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/L-at-nnes/Voxpad/ci.yml?branch=main&style=flat-square&label=build"></a>
  <a href="LICENSE"><img alt="License: GPL-3.0" src="https://img.shields.io/badge/license-GPL--3.0-8b5cf6?style=flat-square"></a>
</p>

<p align="center">
  <img src="docs/images/board.png" alt="A soundboard with the sound inspector open" width="900">
</p>

## Why Voxpad

Most soundboards are either a bloated voice-changer suite or a barebones file list. Voxpad sits in between: a dark, dense interface built for long sessions in the tray, and nothing that gets between a keypress and the sound.

- **Instant.** The whole app is native: a Rust audio engine and a [Slint](https://slint.dev/) interface, no web view, a small memory footprint.
- **Global hotkeys.** Bind a sound to a key combination; it fires while you are in-game and Voxpad is minimized.
- **Heard by others.** Route sounds to a virtual microphone (VB-Cable) so they come through in Discord, games or any voice app, while you keep monitoring on your own speakers.
- **Live mode.** One click and everything your PC plays, a YouTube video, a game, a song, goes through the virtual microphone, no import needed.
- **Portable.** One folder, no installer. Copy it to a USB stick and carry on.
- **Local only.** No account, no cloud, no telemetry.

## Screenshots

<p align="center">
  <img src="docs/images/list.png" alt="List view" width="440">
  <img src="docs/images/album.png" alt="Album view" width="440">
</p>
<p align="center">
  <img src="docs/images/play-all.png" alt="Play all, shuffled, on the Effects tag" width="900">
</p>
<p align="center">
  <img src="docs/images/live.png" alt="Live mode on: the button at the bottom of the rail is lit" width="440">
  <img src="docs/images/live-programs.png" alt="Choosing the programs left out of live mode" width="440">
</p>

## Download

Grab the latest `VoxPad-vX.Y.Z-windows-x64-portable.zip` from the [Releases](https://github.com/L-at-nnes/Voxpad/releases/latest) page, extract it anywhere, and run `voxpad.exe`.

Requires Windows 10 or 11 (x64). To be heard by other people you also need [VB-Cable](https://vb-audio.com/Cable/); Voxpad can install it for you from **Settings → VB-Cable**.

New here? Read the [getting started guide](docs/getting-started.md).

## Features

| | |
|---|---|
| **Soundboards** | Any number of boards, reordered by dragging, each with a cover image (a thumbnail is generated for the rail) or a gradient generated from its name. |
| **Import** | Add a folder or individual `.mp3`, `.wav` and `.flac` files, or drop them on the window. Imports are deduplicated by content; a refresh button re-scans known folders for new files only. |
| **Playback** | One sound at a time per board, optional loop, queue, history with previous/next, seek, infinite shuffle with a short crossfade, and *Play all* to play every sound of a board once, in order or shuffled. |
| **Views** | Cards, List or Album per board (albums come from the files' tags), six zoom levels. |
| **Tags** | Tag sounds and filter any board by tag, including a live *No tag* filter. Turn a tag into its own soundboard, merge a soundboard into another one as a tag, or move a tag with its sounds to another board. |
| **Hotkeys** | Per-sound global keybinds that work while minimized to the tray. |
| **Live mode** | A switch at the bottom of the left rail relays the whole sound of the PC to the virtual microphone, with bars that move with the sound. Programs such as your voice chat can be left out, so friends do not hear themselves. Windows only. |
| **Audio routing** | Monitor on your default device and feed one or several more at the same time (a virtual mic, a headset), loudness normalization with an adjustable strength. |

The full tour is in the [usage guide](docs/usage.md).

## Building from source

You need [Rust](https://rustup.rs/) (stable) and, on Windows, the MSVC build tools.

```powershell
git clone https://github.com/L-at-nnes/Voxpad.git
cd Voxpad
.\build.ps1
```

The script runs `cargo build --release`, then assembles a self-contained `VoxPad-Portable/` folder next to the script (executable plus the VB-Cable installer). More detail, including the dev loop, in [docs/building.md](docs/building.md).

Linux (X11) can be built from source with `cargo build --release` (you need the usual X11, Wayland, fontconfig and ALSA development packages), but it is not packaged and is less tested than Windows.

## Contributing

Bug reports, ideas and pull requests are welcome. Start with [CONTRIBUTING.md](CONTRIBUTING.md) and the [architecture overview](docs/architecture.md) to find your way around the code.

## Credits and license

Voxpad started as a rework of [Soundux](https://github.com/Soundux/Soundux) and has since been rewritten in Rust with a native [Slint](https://slint.dev/) interface. It is not affiliated with Soundux. VB-Cable is a product of [VB-Audio](https://vb-audio.com/); Voxpad does not modify it.

The interface uses [Slint](https://slint.dev/), which is available under the GPL-3.0; Voxpad takes that option, which is why the project as a whole is released under the [GPL-3.0](LICENSE). Slint is not used under its royalty-free or commercial licenses.
