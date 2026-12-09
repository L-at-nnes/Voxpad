# Usage

## Soundboards

The left rail lists your soundboards. `+` creates one. Drag a board up or down the rail to put it where you want, or right-click it and use **Move up** / **Move down**; the order is saved. A board has a name and an optional cover; without a cover, a gradient is generated from its name so every board stays recognizable.

Right-click a board to delete it, or to **merge it into another soundboard**: pick the destination and a tag name (the board's name by default). Every sound moves there under that tag and the board is removed.

Each board remembers its own view mode and zoom level.

### Covers

Pick any `.png`, `.jpg`, `.gif`, `.webp` or `.bmp` image. Voxpad stores a resized copy under `data/covers/`: a small square thumbnail for the rail, and a banner version that is shown whole at the top of the board over a blurred copy of itself. The original file is never touched, and the cover keeps working if you move or delete it. An animated GIF uses its first frame.

## Importing sounds

- **Import files** picks individual `.mp3`, `.wav` or `.flac` files.
- **Import folder** imports every supported file in a folder.
- **Drop** files or folders from your file manager onto the window: they are imported into the open board.
- Imports are deduplicated by file content: importing the same folder twice never creates duplicates.
- Once a board has imported folders, a **refresh** button appears next to *Import folder*. It re-scans those folders and adds only the new files.

Artist, album, year, track and disc tags are read from the files at import time.

## Playing

| Action | Result |
|---|---|
| Click a tile | Plays the sound. Clicking it again stops it. |
| Play another sound in the same board | Cuts the current one. Other boards are independent. |
| Right-click a tile | *Add to queue* or *Manage tags*. |
| Queue | Queued sounds play one after the other as each finishes. |
| Playback bar | Elapsed and remaining time, seek, previous/next through the board's history. |
| **Shuffle play** | Endless random playback for the current board, with a ~200 ms crossfade on skip and seek. Sounds are drawn at random each time, so repeats happen before everything has played. |
| **Play all** | Plays every sound of the current board once, then stops, so each one comes out exactly once. Turn on **Shuffle the order** (off by default, remembered) to shuffle the list first. The button shows how many sounds it will play. While it runs the button turns violet, like *Shuffle play*; click it again to cut the current sound and clear the queue. |

### Play all

*Play all* sits under *Shuffle play* in the inspector. It follows the tag rail: with a tag selected it plays only that tag's sounds, with *No tag* only the untagged ones. The first sound starts immediately and the rest are loaded into the board's queue, so *previous/next* and the playback bar work as usual. Starting it replaces the board's queue and stops endless shuffle if it was running; starting endless shuffle while *Play all* runs cancels it the same way.

While *Play all* runs, the button turns violet and reads **Stop play all**. Clicking it stops the sound that is playing and empties the queue: everything is cancelled, exactly like stopping shuffle. It also switches back to *Play all* by itself once the last sound has ended, or if you clear the queue, press stop in the now-playing card, or pick a sound by hand after the queue has run out. Each board has its own state, so a *Play all* running on one board does not light the button on another.

<p align="center">
  <img src="images/play-all.png" alt="Play all on the Effects tag with the shuffled order switch on" width="800">
</p>

## Views

The toolbar switches the current board between three views:

- **Cards**: a grid of tiles with six zoom levels, a global default and a per-board override. Long names wrap on two lines so they stay readable at small sizes.
- **List**: one row per sound with name, album and duration.
- **Album**: sounds grouped by their album tag. Open an album for its tracklist, then play it in order or shuffled.

## Tags

Add tags to a sound from its inspector or the right-click menu. The tag rail filters the board: *All*, *No tag* (sounds without any tag, updated live), then your tags. Shuffle and Play all stay within the active filter. Drag a tag up or down to reorder the rail (or right-click it and use **Move up** / **Move down**).

Right-click a tag for two actions that work across soundboards:

- **Turn into a soundboard** asks for a name and moves the tag's sounds to a new board (same zoom, view and sort as the original). The tag is removed from the original board, and is not repeated on the moved sounds since the board now plays that role.
- **Move to…** lists the other boards. Pick one to move the tag and all its sounds there. Dragging a tag from the rail onto a board in the left rail does the same.

Moving a tag moves the audio files too, so deleting a sound later still only touches Voxpad's own copy. If a file can't be moved, that sound stays where it was. A tag that already exists on the destination (whatever its case) is merged with it.

## Inspector

The right panel has two faces.

- **No sound selected**: master volume, loop everywhere, loudness normalization and its strength, default zoom, shuffle, play all, now playing and queue.
- **A sound selected**: its keybind, its own volume, loop and tags.

## Hotkeys

Keybinds are global and keep working while Voxpad is minimized to the tray. Click **Add keybind** in a sound's inspector, press the keys, done; the cross removes it.

## Live mode

Sometimes you just want to play something to your friends, a YouTube video or a game, without importing it. The **Live** button at the bottom of the left rail (Windows only) does that: while it is on, everything the PC plays goes through the virtual microphone, at the same time as it plays on your own speakers.

- Click it to switch on. The bars light up and move with the sound; click again to switch off and they go grey. Live mode is always off when Voxpad starts.
- It needs the virtual microphone ticked under **Settings → Output device** (see [getting started](getting-started.md)). If none is ticked, a message says so.
- Without any program left out, it records the system default output device. If you change the default device while it is on, switch it off and on again. If the device disappears, live mode stops by itself and says so.
- Without any program left out, Voxpad's own sounds are part of what the PC plays, so while live mode is on they reach the virtual microphone through it, at your own volume. The separate virtual-mic volume does not apply until you switch it off.
- Everything you hear is heard by the others: notifications, system sounds and any other app too. Close what you do not want to share, or leave it out (below).

<p align="center">
  <img src="images/live.png" alt="Live mode on: the button at the bottom of the rail is lit" width="700">
</p>

### Leaving programs out

In a call (Discord, Fluxer…) the voice of your friends is part of what the PC plays, so without care they would hear themselves back, a moment late. Leave your voice chat out of live mode:

1. Right-click the **Live** button, or open **Settings → Live mode**.
2. Tick the programs to leave out. The list holds every running program: the ones you left out come first, then those making sound right now, then the rest. Type to search, the refresh button looks again.
3. A program that is not running, or not listed, can be added with **Add program…** by picking its `.exe`. It stays in the list until you untick it.

<p align="center">
  <img src="images/live-programs.png" alt="The programs left out of live mode" width="700">
</p>

Changes apply at once, even while live mode is on. Programs are matched by the name of their executable (`Discord.exe`), whatever its folder, and their child processes go with them. With at least one program left out, Voxpad records each program that makes sound separately and mixes them, instead of the whole device. Because of that:

- Windows system sounds (notifications) are not sent.
- A program is picked up within about a quarter of a second after it starts making sound.
- A program is recorded wherever it plays, even on a device other than the default one.
- Voxpad itself is never recorded, since it plays live mode into the virtual microphone. Its own sounds go straight to the virtual microphone as when live mode is off, with the virtual-mic volume.
- A program is not recorded with its children when Voxpad or a program left out is one of them (Windows Explorer, which starts most programs, is the usual case). Its children that make sound are recorded one by one instead.
- It needs Windows 10 version 2004 or later; otherwise a message says so.

## Settings

| Setting | Effect |
|---|---|
| Output device | Extra outputs, usually the virtual mic: click devices to add or remove them, any number at once. Your own speakers (the system default device) always play too, so you hear what others hear. Ticking the default device here does not play it twice. |
| VB-Cable | Detects the driver and installs it from the bundled installer. |
| Minimize to tray on close | Closing the window hides Voxpad instead of quitting. |
| Launch on Windows startup | Starts Voxpad minimized to the tray. The registry entry is rewritten to the current folder on each launch, so moving the folder is safe. |
| Default grid zoom | Tile size for boards without a custom zoom. |

## Data and backups

Everything lives in `data/` next to the executable: `config.json` (boards and settings), `sounds/` (imported copies), `covers/` (cover thumbnails and banners), `trash/` (deleted sounds, when *delete to trash* is on) and `voxpad.log`. If `config.json` is not valid JSON it is renamed `config_old_<timestamp>.json`. If only part of it cannot be read, the readable part is kept and a copy of the original is saved as `config_old_<timestamp>.json`. Either way nothing is silently overwritten.
