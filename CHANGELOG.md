# Changelog

## 0.1.4 - 2026-12-23

- kdotool is now bundled with the plugin (built from upstream v0.3.0, Apache-2.0, licence in `third_party/kdotool/`), so it no longer has to be installed separately. A kdotool already installed on the system is still preferred. (#1)
- Logs which kdotool is in use, and warns once if none can be found.

## 0.1.3 - 2026-12-23

- App names now come from the desktop file KWin associates with the window (the name KDE's task manager shows), queried via KWin's D-Bus getWindowInfo; fallbacks are desktop-file matching and a cleaned-up window class (com.anthropic.Claude -> Claude). Generic audio stream names such as Discord's "WEBRTC VoiceEngine" are no longer used as titles.
- Focus is tracked by KWin window id: each poll is one kdotool call plus stream volumes; PID, class, Steam id and desktop file are only looked up when the window changes.
- Bar and muted colours from the property inspector are now actually used.
- Keys: the property inspector can now choose Volume up / Volume down / Toggle mute (it previously always saved "up"), and keys now show the app icon, name and volume.
- All host commands are now async (tokio::process) instead of blocking the runtime.
- Dial and key changes no longer re-query the focused window; volume/mute writes are queued and coalesced so fast rotation doesn't lag.
- pw-dump lookups back off (1 s up to 8 s) while the focused app has no audio streams.
- Names and icons are cached per window; desktop-file matching is now exact.
- Streams that disappear are detected and looked up again.
- Single rendering path for dials and keys; failures are logged.
- New plugin icon (dark tile instead of a white outline that vanished on light backgrounds).

## 0.1.2 - 2026-12-23

- Steam games (native and Proton) now show the game's full name from the Steam library instead of the process name (e.g. Counter-Strike 2 instead of cs2), detected via the process's SteamAppId.
- Fixed Steam game icons not loading (the librarycache regex never matched).

## 0.1.1 - 2026-08-23

- Renamed the plugin to KDE Focused App Volume to make the current KDE Plasma requirement explicit.

## 0.1.0 - 2026-08-22

Initial release.

- Focused application volume control for KDE Plasma
- Stream Deck+ dial support
- Configurable volume step
- Press/touch to mute
- Live application name, icon, volume percentage, and level bar
- Process-tree audio detection for applications such as Signal
- Steam/Proton game support
- Volume constrained to 0–100%
- OpenDeck Flatpak support
