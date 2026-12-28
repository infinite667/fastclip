# FastClip

**[Download FastClip 0.5.0 for Windows](https://github.com/infinite667/fastclip/raw/main/download/FastClip-Setup.exe)**

A free, lightweight clip recorder for Windows 10 and 11, written in Rust. It holds the last moments of your screen and sound, and keeps them when you press a key or when something happens in your game.

![The settings of one game](docs/settings.png)

## What it does

- **Instant replay.** Alt+F8 saves the last 30 seconds, or any length from 5 seconds to 4 hours. It works in games and on the desktop.
- **Automatic highlights.** Plays that follow each other become one clip, from before the first to after the last. Each game has its own events and times.
- **Full matches.** Records each game from start to finish next to the clips, and keeps the newest 3, 10 or all of them.
- **Names that tell.** "Penta kill, Ahri", with the mode and the time, sorted by game in `Videos\FastClip`.
- **Editor.** Cut out several parts and save them as one clip or as separate ones, or shrink a clip to fit a chat.
- **Every game.** Finds games from Steam, Epic, Xbox, Riot and others. Add any program it misses.
- **Updates itself.** Says when there is a new version, and installs it when you press Update.
- **Light.** One program of about 1 MB that records on the graphics card's own video encoder, at an even quality so that calm scenes stay small.

## Automatic highlights

| Game | Events | Source |
| --- | --- | --- |
| Counter-Strike 2 | Kills, assists, deaths | Game State Integration |
| League of Legends | Kills, assists, deaths, dragon, baron, herald | Live Client Data API |
| Rocket League | Goals, assists, saves, demos | Stats API |
| Dota 2 | Kills, assists, deaths | Game State Integration (add `-gamestateintegration` to the launch options) |

These are the games' own local interfaces. FastClip doesn't read game memory or change game code. Highlights are on for Counter-Strike 2 and League of Legends, and one switch away for the others. For any other game, use the hotkey.

## Getting started

1. Download the setup above and run it. It installs for your Windows account only, so it never asks for an administrator.
2. FastClip sits in the tray, next to the clock, and starts holding the last 30 seconds.
3. Play. Press **Alt+F8** after a good moment, or let a game with automatic highlights do it for you.
4. Click the tray icon to see your clips.

| In a game or anywhere | |
| --- | --- |
| Alt+F8 | Save the last 30 seconds |
| Alt+F7 | Save the last 15 seconds |
| Alt+F6 | Start or stop a recording |

You can change these keys and lengths in the settings.

| In the editor | |
| --- | --- |
| Space | Play or pause |
| Left, Right | Move by a second, or by a tenth with Shift |
| I, O | Start or end the part here |
| S | Split here |
| Ctrl+C | Copy the clip, to paste in a chat |
| F2 | Rename |
| Delete | Remove the part, or the clip if it has only one |

## Your clips stay yours

- Clips are ordinary MP4 files in `Videos\FastClip`, in a folder for each game. You can move, copy or play them without FastClip.
- There is no account, and nothing is uploaded. FastClip only goes online to look for a new version on GitHub, and you can switch that off.
- Uninstalling removes FastClip and its settings, but never your clips.

## Good to know

This is an early version: highlights have been tested in one real League practice session, and with simulated data for the other games. The installer isn't signed, so Windows may warn about an unknown publisher.

## Building

On Linux, with `mingw-w64`, `nsis` and the Rust target `x86_64-pc-windows-gnu` installed:

```sh
cargo test    # the parts that don't need Windows
./build.sh    # dist/fastclip.exe and the installer
./release.sh "What's new, in one line"    # commits the installer and tells every FastClip about it
```

FastClip reads `download/latest.txt` on the main branch to learn of a new version. The version number is in `Cargo.toml`, `assets/installer.nsi`, `assets/fastclip.rc`, `assets/fastclip.manifest` and this file.

`tools/check.ps1` and `tools/check-media.ps1` try a build on a real Windows PC.

If the `gh` tool is installed and signed in, `release.sh` also puts the installer on the [releases page](https://github.com/infinite667/fastclip/releases), with the same line as its notes.

---

FastClip isn't affiliated with or endorsed by the makers of these games.
