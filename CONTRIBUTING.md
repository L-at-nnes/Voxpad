# Contributing to Voxpad

Thanks for considering a contribution. Bug reports, small fixes, new ideas and documentation improvements are all welcome.

## Before you start

- **Bugs.** Search the [issues](https://github.com/L-at-nnes/Voxpad/issues) first, then open one with the bug template. Attach `data/voxpad.log` when it is relevant.
- **Features.** Open an issue before writing code for anything beyond a small change, so we can agree on scope. Voxpad is deliberately focused: a local, fast soundboard. No voice changer, no online library, no accounts.
- **Small fixes** (typos, obvious bugs, docs) can go straight to a pull request.

## Setup

See [docs/building.md](docs/building.md) for prerequisites and the dev loop, and [docs/architecture.md](docs/architecture.md) for a map of the code.

```powershell
git clone https://github.com/<you>/Voxpad.git
cd Voxpad
.\build.ps1          # full portable build, also checks your toolchain
```

## Making a change

1. Fork the repository and create a branch from `main`: `git switch -c fix/short-description`.
2. Keep the change focused. One concern per pull request, and no unrelated reformatting.
3. Follow the style of the surrounding code, including comment density and naming. The code must pass `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings`; CI enforces both.
4. Add or update tests when behavior changes (`cargo test`). UI behavior is covered by headless tests in `tests/ui_smoke.rs`, which drive the real session against the demo library in `src/ui/demo.rs`.
5. For UI changes, include a screenshot in the pull request (`cargo run --example screenshots` renders the docs images headless) and reuse the tokens in `ui/theme.slint` and the `Vx*` components in `ui/widgets.slint`.

## Commit messages

[Conventional Commits](https://www.conventionalcommits.org/), lowercase, imperative, no trailing period:

```
fix(tags): keep the active filter after deleting a sound
feat(import): support .ogg files
docs(usage): explain the queue
```

Common types: `feat`, `fix`, `refactor`, `docs`, `test`, `chore`.

## Pull requests

- Fill in the template: what changed, how you tested it.
- CI checks formatting and clippy, runs the tests and builds the portable package; it must be green.
- Expect review comments. They are about the code, not about you.

## Good first areas

- Additional audio formats (symphonia features in `Cargo.toml`).
- Linux polish (hotkeys and audio routing).
- Drag and drop: reordering boards and tags, and dropping files onto the window.

## License

By contributing you agree that your work is released under the project's [GPL-3.0](LICENSE) license.
