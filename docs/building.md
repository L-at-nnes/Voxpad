# Building from source

## Prerequisites

| Tool | Notes |
|---|---|
| [Rust](https://rustup.rs/) | Stable toolchain, 1.95 or newer. |
| Windows | MSVC build tools. Nothing else: the interface is compiled into the executable. |
| Linux | A C toolchain and the X11/Wayland, fontconfig and ALSA development packages. |

## Portable build (Windows)

```powershell
.\build.ps1
```

The script:

1. builds the app with `cargo build --release` (the Slint interface is compiled into the executable);
2. assembles `VoxPad-Portable/` with `voxpad.exe` and the VB-Cable installer, downloaded once from VB-Audio and cached under `target/`.

If the download fails the build still succeeds, only the in-app VB-Cable install is unavailable. `VoxPad-Portable/` is git-ignored.

## Development loop

```powershell
cargo run
```

The Slint files in `ui/` are compiled by `build.rs` on every build, so there is no separate frontend step. Data is stored in `data/` next to the executable (`target/debug/data/` in dev); set `VOXPAD_DATA_DIR` to use another folder.

## Tests and checks

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test                          # core logic and the headless UI tests
cargo run --example screenshots     # regenerates docs/images/*.png from the demo library
```

The UI tests render the real windows with Slint's software renderer, without a display or an audio device.

## Releases

Every push to `main` and every pull request runs the CI workflow (format, clippy, tests, portable build).

Releases are built by GitHub Actions. Pushing a tag that starts with `v` runs the tests (a failing test stops the release), builds the portable package on Windows and attaches the zip to a GitHub release:

```powershell
git tag v0.3.0
git push origin v0.3.0
```

Bump `version` in `Cargo.toml` first so the binary and the tag agree.
