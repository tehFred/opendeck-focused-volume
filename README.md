# KDE Focused App Volume for OpenDeck

A Linux/OpenDeck plugin that makes a Stream Deck+ dial automatically control the volume of whichever application currently has focus.

Switch from Spotify to a game, Signal, Firefox, or another application and the dial follows it automatically.

## Features

- Automatically follows the currently focused KDE Plasma window
- Stream Deck+ encoder volume control
- Configurable volume step
- Dial press/touch toggles mute
- Live application name
- Live application icon where available
- Live volume percentage and level bar
- Supports applications with child audio processes, including Electron apps such as Signal
- Supports Steam/Proton games
- Volume is strictly limited to 0–100%
- Supports OpenDeck Flatpak installations

## Requirements

- Linux
- KDE Plasma / KWin
- PipeWire + WirePlumber
- OpenDeck
- kdotool
- wpctl
- pw-dump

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

1. Uses KWin via kdotool to determine the focused application's PID.
2. Resolves that process and its descendants to PipeWire audio clients and nodes.
3. Reads the current PipeWire volume and mute state.
4. Controls the corresponding PipeWire nodes directly with wpctl.
5. Updates the Stream Deck+ display when focus or audio state changes.

Steam/Proton games are also identified using their steam_app_<appid> window class so locally cached Steam artwork can be used where available.

## AI-assisted development disclosure

ChatGPT by OpenAI was used during the development and testing of this project.

It assisted with code development, debugging, refactoring, build-error analysis, and test design. The resulting plugin was built and tested on a real Linux/KDE Plasma/OpenDeck/Stream Deck+ setup, including testing with native Linux applications, Electron applications, and Steam/Proton games.

## Credits

This project was derived from and builds upon:

- sjourdois/opendeck-pipewire
  https://github.com/sjourdois/opendeck-pipewire
- OpenAction
  https://github.com/OpenActionAPI
- OpenDeck
  https://github.com/nekename/OpenDeck

Focused-application tracking, process-tree audio resolution, dynamic application display information, Steam/Proton handling, and focused-app volume behaviour were developed for this project.

## License

GPL-3.0-or-later. See LICENSE.
