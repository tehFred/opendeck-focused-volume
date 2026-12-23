# KDE Focused App Volume for OpenDeck

A Linux/OpenDeck plugin that makes a Stream Deck+ dial automatically control the volume of whichever application currently has focus.

Switch from Spotify to a game, Signal, Firefox, or another application and the dial follows it automatically.

## Features

- Automatically follows the currently focused KDE Plasma window
- Stream Deck+ encoder volume control
- Configurable volume step
- Dial press/touch toggles mute
- Normal keys: choose Volume up, Volume down or Toggle mute; keys show the app icon, name and volume
- Custom bar and muted colours
- Live application name, taken from the desktop file KDE uses for the window (the name the task manager shows)
- Live application icon where available
- Live volume percentage and level bar
- Supports applications with child audio processes, including Electron apps such as Signal
- Supports Steam games, native and Proton, showing the game's Steam library name and icon
- Volume is strictly limited to 0–100%
- Supports OpenDeck Flatpak installations

## Requirements

- Linux
- KDE Plasma / KWin
- PipeWire + WirePlumber
- OpenDeck
- kdotool (bundled with the plugin; a system-installed kdotool is used instead if present)
- wpctl
- pw-dump
- qdbus6, qdbus or gdbus (optional, for KDE's app names; falls back without it)

The current focus-detection implementation uses kdotool, so KDE Plasma is currently required.

## Building

Run:

    cargo build --release

Development checks:

    cargo fmt --check
    cargo clippy --all-targets -- -D warnings
    cargo build --release

## Manual installation

Plugin bundle ID:

    io.github.tehfred.focusedvolume.sdPlugin

Normal OpenDeck installation:

    ~/.config/opendeck/plugins/

OpenDeck Flatpak:

    ~/.var/app/me.amankhanna.opendeck/config/opendeck/plugins/

GitHub releases will provide a prebuilt .sdPlugin.zip bundle.

## How it works

The plugin:

1. Polls the active KWin window with kdotool. When it changes, it reads the window's PID and class, and asks KWin over D-Bus (`getWindowInfo`) which desktop file the window belongs to.
2. Names the app from that desktop file, the same name KDE's task manager shows. If KWin doesn't know, it matches a desktop file itself, then falls back to a cleaned-up window class.
3. Steam games, native or Proton, are recognised from the process's `SteamAppId` (or a `steam_app_<appid>` window class); the name comes from the Steam library manifest and the icon from Steam's local artwork cache.
4. Resolves the process and its descendants to PipeWire audio clients and output streams, backing off while the app has no audio.
5. Reads volume and mute with wpctl, and applies dial and key changes through a queue so fast rotation doesn't pile up commands.
6. Updates the Stream Deck+ display, and any keys, when focus or audio state changes.

## AI-assisted development disclosure

ChatGPT by OpenAI was used during the development and testing of this project.

It assisted with code development, debugging, refactoring, build-error analysis, and test design. The resulting plugin was built and tested on a real Linux/KDE Plasma/OpenDeck/Stream Deck+ setup, including testing with native Linux applications, Electron applications, and Steam/Proton games.

From version 0.1.2, changes were developed with Claude by Anthropic (code, review and fixes), and tested on the same setup.

## Credits

This project was derived from and builds upon:

- sjourdois/opendeck-pipewire
  https://github.com/sjourdois/opendeck-pipewire
- OpenAction
  https://github.com/OpenActionAPI
- kdotool by Jin Liu (Apache-2.0), bundled for focus detection
  https://github.com/jinliu/kdotool
- OpenDeck
  https://github.com/nekename/OpenDeck

Focused-application tracking, process-tree audio resolution, dynamic application display information, Steam/Proton handling, and focused-app volume behaviour were developed for this project.

## License

GPL-3.0-or-later. See LICENSE.
