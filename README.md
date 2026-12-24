# FastClip

A free, lightweight clip recorder for Windows 10 and 11, written in Rust. It holds the last moments of your screen and sound, and keeps them when you press a key or when something happens in your game.

![The Highlights tab](docs/highlights.png)

## What it does

- **Instant replay.** Alt+F8 saves the last 30 seconds, or any length from 5 seconds to 4 hours. It works in games and on the desktop.
- **Automatic highlights.** Plays close together become one clip, from before the first to after the last. Each game has its own events and times.
- **Clips sorted by game**, with a small editor to trim them and shrink them for sharing.
- **Light.** One program of under 1 MB that records on the graphics card's own video encoder. In a desktop test at 1080p60 it used about 27 MB of memory and 8% of one processor core.

## Automatic highlights

| Game | Events | Source |
| --- | --- | --- |
| Counter-Strike 2 | Kills, assists, deaths | Game State Integration |
| League of Legends | Kills, assists, deaths, dragon, baron, herald | Live Client Data API |
| Rocket League | Goals, assists, saves, demos | Stats API |
| Dota 2 | Kills, assists, deaths | Game State Integration (add `-gamestateintegration` to the launch options) |

These are the games' own local interfaces. FastClip doesn't read game memory or change game code. Highlights are off until you switch them on. For any other game, use the hotkey.

This is an early version: the highlights have been tested with simulated game data, not yet in many real matches.

## Building

On Linux, with `mingw-w64`, `nsis` and the Rust target `x86_64-pc-windows-gnu` installed:

```sh
cargo test    # the parts that don't need Windows
./build.sh    # dist/fastclip.exe and the installer
```

`tools/check.ps1` and `tools/check-media.ps1` try a build on a real Windows PC.

---

FastClip isn't affiliated with or endorsed by the makers of these games.
