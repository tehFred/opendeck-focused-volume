//! Tracks the focused KDE window, resolves its PipeWire output streams and
//! keeps every visible instance of the action up to date.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use log::{debug, info, warn};
use openaction::*;
use serde_json::{Value, json};
use tokio::process::Command;
use tokio::sync::Notify;

use crate::actions::focused_app_volume::FocusedAppVolumeSettings;

pub(crate) const ACTION_UUID: &str = "io.github.tehfred.focusedvolume.focusedappvolume";

const POLL_INTERVAL: Duration = Duration::from_millis(250);
const DIAL_RECONCILE_DELAY: Duration = Duration::from_millis(500);
const NODE_LOOKUP_MIN: Duration = Duration::from_secs(1);
const NODE_LOOKUP_MAX: Duration = Duration::from_secs(8);
const DEFAULT_ICON: &str = "icons/appVolume.svg";

// ---------------------------------------------------------------------------
// Shared state
// ---------------------------------------------------------------------------

#[derive(Clone, Default, PartialEq)]
pub(crate) struct DisplayState {
	pub(crate) title: String,
	pub(crate) volume: f32,
	pub(crate) muted: bool,
	pub(crate) known: bool,
	pub(crate) icon: Option<String>,
}

#[derive(Default)]
struct SharedState {
	pid: Option<u32>,
	display: DisplayState,
	node_ids: Vec<u32>,
	last_dial: Option<Instant>,
	pending_write: Option<PendingWrite>,
}

struct PendingWrite {
	node_ids: Vec<u32>,
	volume: Option<f32>,
	muted: bool,
}

static SHARED: LazyLock<Mutex<SharedState>> = LazyLock::new(Default::default);
static WRITE_NOTIFY: LazyLock<Notify> = LazyLock::new(Notify::new);
static SETTINGS: LazyLock<Mutex<HashMap<InstanceId, FocusedAppVolumeSettings>>> =
	LazyLock::new(Default::default);
static DESKTOP_CACHE: LazyLock<Mutex<HashMap<String, DesktopInfo>>> =
	LazyLock::new(Default::default);
static STEAM_CACHE: LazyLock<Mutex<HashMap<u32, SteamInfo>>> = LazyLock::new(Default::default);

pub(crate) fn store_settings(instance: &Instance, settings: &FocusedAppVolumeSettings) {
	SETTINGS
		.lock()
		.unwrap()
		.insert(instance.instance_id.clone(), settings.clone());
}

pub(crate) fn forget_settings(instance: &Instance) {
	SETTINGS.lock().unwrap().remove(&instance.instance_id);
}

fn settings_for(instance: &Instance) -> FocusedAppVolumeSettings {
	SETTINGS
		.lock()
		.unwrap()
		.get(&instance.instance_id)
		.cloned()
		.unwrap_or_default()
}

pub(crate) fn current_display() -> DisplayState {
	SHARED.lock().unwrap().display.clone()
}

/// Optimistically apply a volume change and queue the PipeWire write.
pub(crate) fn adjust(delta: f32) -> Option<DisplayState> {
	let mut state = SHARED.lock().unwrap();

	if !state.display.known || state.node_ids.is_empty() {
		return None;
	}

	state.display.volume = (state.display.volume + delta).clamp(0.0, 1.0);
	state.display.muted = false;
	state.last_dial = Some(Instant::now());
	state.pending_write = Some(PendingWrite {
		node_ids: state.node_ids.clone(),
		volume: Some(state.display.volume),
		muted: false,
	});

	let display = state.display.clone();
	drop(state);

	WRITE_NOTIFY.notify_one();
	Some(display)
}

/// Optimistically toggle mute and queue the PipeWire write.
pub(crate) fn toggle_mute() -> Option<DisplayState> {
	let mut state = SHARED.lock().unwrap();

	if !state.display.known || state.node_ids.is_empty() {
		return None;
	}

	state.display.muted = !state.display.muted;
	state.last_dial = Some(Instant::now());

	// Keep any queued volume change, but apply the new mute state with it.
	let volume = state.pending_write.as_ref().and_then(|w| w.volume);
	state.pending_write = Some(PendingWrite {
		node_ids: state.node_ids.clone(),
		volume,
		muted: state.display.muted,
	});

	let display = state.display.clone();
	drop(state);

	WRITE_NOTIFY.notify_one();
	Some(display)
}

// ---------------------------------------------------------------------------
// Host commands (async, Flatpak-aware)
// ---------------------------------------------------------------------------

fn in_flatpak() -> bool {
	static FLATPAK: LazyLock<bool> = LazyLock::new(|| Path::new("/.flatpak-info").exists());
	*FLATPAK
}

fn host_command(program: &str, args: &[&str]) -> Command {
	let mut cmd = if in_flatpak() {
		let mut c = Command::new("flatpak-spawn");
		c.arg("--host").arg(program);
		c
	} else {
		Command::new(program)
	};

	cmd.args(args).stdin(Stdio::null()).kill_on_drop(true);
	cmd
}

async fn host_bytes(program: &str, args: &[&str]) -> Option<Vec<u8>> {
	let output = match host_command(program, args).output().await {
		Ok(output) => output,
		Err(error) => {
			warn!("failed to run {program}: {error}");
			return None;
		}
	};

	if !output.status.success() {
		debug!(
			"{program} exited with {}: {}",
			output.status,
			String::from_utf8_lossy(&output.stderr).trim()
		);
		return None;
	}

	Some(output.stdout)
}

async fn host_text(program: &str, args: &[&str]) -> Option<String> {
	let bytes = host_bytes(program, args).await?;
	Some(String::from_utf8_lossy(&bytes).trim().to_owned())
}

// ---------------------------------------------------------------------------
// Focus + volume poll (one host process per tick)
// ---------------------------------------------------------------------------

struct Focus {
	pid: u32,
	class: String,
	appid: Option<u32>,
	/// Desktop file id KWin associates with the window (what the task manager uses).
	desktop_file: String,
}

struct Poll {
	window: String,
	/// Only filled in when the active window differs from the one passed in.
	focus: Option<Focus>,
	/// `None` means the node was asked about but no longer exists.
	volumes: HashMap<u32, Option<(f32, bool)>>,
}

/// kdotool shipped next to the plugin binary; the host's own kdotool is preferred.
static BUNDLED_KDOTOOL: LazyLock<String> = LazyLock::new(|| {
	std::env::current_exe()
		.ok()
		.and_then(|exe| exe.parent().map(|dir| dir.join("kdotool")))
		.map(|path| path.to_string_lossy().into_owned())
		.unwrap_or_default()
});

static NO_KDOTOOL_WARNED: AtomicBool = AtomicBool::new(false);

const POLL_SCRIPT: &str = r#"
bundled="$1"
last="$2"
shift 2
if command -v kdotool >/dev/null 2>&1; then
	kd=kdotool
elif [ -x "$bundled" ]; then
	kd="$bundled"
else
	printf 'error=no-kdotool\n'
	exit 0
fi
wid="$("$kd" getactivewindow 2>/dev/null)" || exit 1
[ -n "$wid" ] || exit 1
printf 'window=%s\n' "$wid"
if [ "$wid" != "$last" ]; then
	pid="$("$kd" getwindowpid "$wid" 2>/dev/null)"
	class="$("$kd" getwindowclassname "$wid" 2>/dev/null)"
	appid="$(tr '\0' '\n' 2>/dev/null < "/proc/$pid/environ" | sed -n 's/^SteamAppId=//p;s/^SteamGameId=//p' | grep -E '^[0-9]+$' | head -n1)"
	desktop=""
	for q in qdbus6 qdbus; do
		command -v "$q" >/dev/null 2>&1 || continue
		desktop="$("$q" org.kde.KWin /KWin org.kde.KWin.getWindowInfo "$wid" 2>/dev/null | sed -n 's/^desktopFile: //p' | head -n1)"
		break
	done
	if [ -z "$desktop" ] && command -v gdbus >/dev/null 2>&1; then
		desktop="$(gdbus call --session --dest org.kde.KWin --object-path /KWin --method org.kde.KWin.getWindowInfo "$wid" 2>/dev/null | grep -o "'desktopFile': <'[^']*'>" | sed "s/.*<'\(.*\)'>/\1/")"
	fi
	printf 'kdotool=%s\npid=%s\nclass=%s\nappid=%s\ndesktop=%s\n' "$kd" "$pid" "$class" "$appid" "$desktop"
fi
for node in "$@"; do
	printf 'node=%s %s\n' "$node" "$(wpctl get-volume "$node" 2>/dev/null)"
done
"#;

async fn poll(last_window: &str, node_ids: &[u32]) -> Option<Poll> {
	let nodes: Vec<String> = node_ids.iter().map(u32::to_string).collect();

	let mut args = vec![
		"-c",
		POLL_SCRIPT,
		"sh",
		BUNDLED_KDOTOOL.as_str(),
		last_window,
	];
	args.extend(nodes.iter().map(String::as_str));

	let output = host_text("sh", &args).await?;

	let mut window = None;
	let mut fields: HashMap<&str, &str> = HashMap::new();
	let mut volumes = HashMap::new();

	for line in output.lines() {
		let Some((key, value)) = line.split_once('=') else {
			continue;
		};

		match key {
			"window" => window = Some(value.trim().to_owned()),
			"node" => {
				let mut parts = value.splitn(2, ' ');

				let Some(node) = parts.next().and_then(|v| v.parse::<u32>().ok()) else {
					continue;
				};

				let rest = parts.next().unwrap_or("");

				let volume = rest
					.strip_prefix("Volume:")
					.and_then(|v| v.split_whitespace().next())
					.and_then(|v| v.parse::<f32>().ok())
					.map(|v| (v, rest.contains("[MUTED]")));

				volumes.insert(node, volume);
			}
			_ => {
				fields.insert(key, value.trim());
			}
		}
	}

	if fields.get("error") == Some(&"no-kdotool") {
		if !NO_KDOTOOL_WARNED.swap(true, Ordering::Relaxed) {
			warn!(
				"kdotool not found on the host and no bundled copy at {}",
				BUNDLED_KDOTOOL.as_str()
			);
		}
		return None;
	}

	if let Some(kd) = fields.get("kdotool") {
		static LOGGED: AtomicBool = AtomicBool::new(false);
		if !LOGGED.swap(true, Ordering::Relaxed) {
			info!("using kdotool: {kd}");
		}
	}

	let window = window.filter(|w| !w.is_empty())?;

	let focus = match fields.get("pid").and_then(|v| v.parse::<u32>().ok()) {
		Some(pid) => {
			let class = fields
				.get("class")
				.copied()
				.unwrap_or("")
				.trim_end_matches(".exe")
				.trim_end_matches(".EXE")
				.to_owned();

			let class_appid = class
				.to_ascii_lowercase()
				.strip_prefix("steam_app_")
				.and_then(|id| id.parse::<u32>().ok());

			let env_appid = fields.get("appid").and_then(|v| v.parse::<u32>().ok());

			Some(Focus {
				pid,
				appid: class_appid.or(env_appid).filter(|id| *id != 0),
				desktop_file: fields.get("desktop").copied().unwrap_or("").to_owned(),
				class,
			})
		}
		None => None,
	};

	Some(Poll {
		window,
		focus,
		volumes,
	})
}

// ---------------------------------------------------------------------------
// PipeWire node resolution
// ---------------------------------------------------------------------------

fn value_u64(v: &Value) -> Option<u64> {
	match v {
		Value::Number(n) => n.as_u64(),
		Value::String(s) => s.parse().ok(),
		_ => None,
	}
}

fn value_u32(v: &Value) -> Option<u32> {
	value_u64(v).and_then(|v| u32::try_from(v).ok())
}

fn clean_title(name: &str) -> String {
	let name = name.trim();

	if name.to_ascii_lowercase().ends_with(".exe") {
		name[..name.len() - 4].to_owned()
	} else {
		name.to_owned()
	}
}

async fn process_tree_pids(root: u32) -> HashSet<u32> {
	let mut result = HashSet::from([root]);

	let Some(output) = host_text("ps", &["-eo", "pid=,ppid="]).await else {
		return result;
	};

	let relationships: Vec<(u32, u32)> = output
		.lines()
		.filter_map(|line| {
			let mut fields = line.split_whitespace();
			let pid = fields.next()?.parse().ok()?;
			let ppid = fields.next()?.parse().ok()?;
			Some((pid, ppid))
		})
		.collect();

	loop {
		let mut changed = false;

		for (pid, ppid) in &relationships {
			if result.contains(ppid) && result.insert(*pid) {
				changed = true;
			}
		}

		if !changed {
			break;
		}
	}

	result
}

async fn resolve_audio_nodes(pid: u32) -> Vec<(u32, String)> {
	let process_pids = process_tree_pids(pid).await;

	let Some(dump) = host_text("pw-dump", &[]).await else {
		warn!("pw-dump failed");
		return Vec::new();
	};

	let Ok(all) = serde_json::from_str::<Value>(&dump) else {
		warn!("pw-dump output was not valid JSON");
		return Vec::new();
	};

	let Some(objects) = all.as_array() else {
		return Vec::new();
	};

	let mut client_names = HashMap::new();

	for client in objects {
		if client.get("type").and_then(Value::as_str) != Some("PipeWire:Interface:Client") {
			continue;
		}

		let Some(props) = client.get("info").and_then(|v| v.get("props")) else {
			continue;
		};

		let Some(client_pid) = props.get("application.process.id").and_then(value_u32) else {
			continue;
		};

		if !process_pids.contains(&client_pid) {
			continue;
		}

		let Some(client_id) = client.get("id").and_then(value_u64) else {
			continue;
		};

		let name = props
			.get("application.name")
			.and_then(Value::as_str)
			.unwrap_or("")
			.to_owned();

		client_names.insert(client_id, name);
	}

	let mut result: Vec<(u32, String)> = Vec::new();

	for node in objects {
		if node.get("type").and_then(Value::as_str) != Some("PipeWire:Interface:Node") {
			continue;
		}

		let Some(props) = node.get("info").and_then(|v| v.get("props")) else {
			continue;
		};

		if props.get("media.class").and_then(Value::as_str) != Some("Stream/Output/Audio") {
			continue;
		}

		let Some(client_id) = props.get("client.id").and_then(value_u64) else {
			continue;
		};

		let Some(client_name) = client_names.get(&client_id) else {
			continue;
		};

		let Some(node_id) = node.get("id").and_then(value_u32) else {
			continue;
		};

		let name = props
			.get("application.name")
			.and_then(Value::as_str)
			.filter(|v| !v.is_empty())
			.unwrap_or(client_name);

		if !result.iter().any(|(id, _)| *id == node_id) {
			result.push((node_id, clean_title(name)));
		}
	}

	result
}

/// An audio stream name is only trusted when it clearly belongs to the app
/// (stream names are often generic, e.g. Discord's "WEBRTC VoiceEngine").
fn matching_node_title(class: &str, nodes: &[(u32, String)]) -> Option<String> {
	let class_lower = class.to_ascii_lowercase();
	let short_lower = class_lower
		.rsplit('.')
		.next()
		.unwrap_or(&class_lower)
		.to_owned();

	if short_lower.is_empty() || class_lower.starts_with("steam_app_") {
		return None;
	}

	nodes
		.iter()
		.map(|(_, name)| clean_title(name))
		.find(|name| {
			let name_lower = name.to_ascii_lowercase();
			!name_lower.is_empty()
				&& (name_lower.contains(&short_lower) || short_lower.contains(&name_lower))
		})
}

/// `com.anthropic.Claude` -> `Claude`, `signal` -> `Signal`, `steam_app_123` stays as-is.
fn pretty_class(class: &str) -> String {
	let title = clean_title(class);

	if title.is_empty() {
		return "Focused App".to_owned();
	}

	if title.to_ascii_lowercase().starts_with("steam_app_") {
		return title;
	}

	let short = title
		.rsplit('.')
		.next()
		.filter(|s| !s.is_empty())
		.unwrap_or(&title);
	let mut chars = short.chars();

	match chars.next() {
		Some(first) => first.to_uppercase().chain(chars).collect(),
		None => title,
	}
}

// ---------------------------------------------------------------------------
// Steam + icon lookup (both cached)
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct SteamInfo {
	name: Option<String>,
	icon: Option<String>,
}

const STEAM_SCRIPT: &str = r#"
appid="$1"
name=""
icon=""

for steamroot in "$HOME/.local/share/Steam" "$HOME/.steam/steam" "$HOME/.var/app/com.valvesoftware.Steam/.local/share/Steam"; do
	[ -d "$steamroot/steamapps" ] || continue

	if [ -z "$name" ]; then
		libs="$steamroot"
		vdf="$steamroot/steamapps/libraryfolders.vdf"
		if [ -f "$vdf" ]; then
			libs="$libs
$(sed -n 's/^[[:space:]]*"path"[[:space:]]*"\(.*\)"[[:space:]]*$/\1/p' "$vdf")"
		fi

		while IFS= read -r lib; do
			[ -n "$lib" ] || continue
			acf="$lib/steamapps/appmanifest_$appid.acf"
			if [ -f "$acf" ]; then
				name="$(sed -n 's/^[[:space:]]*"name"[[:space:]]*"\(.*\)"[[:space:]]*$/\1/p' "$acf" | head -n1)"
				[ -n "$name" ] && break
			fi
		done <<LIBS
$libs
LIBS
	fi

	if [ -z "$icon" ]; then
		cache="$steamroot/appcache/librarycache"
		if [ -d "$cache/$appid" ]; then
			icon="$(find "$cache/$appid" -maxdepth 1 -type f -regextype posix-extended -regex '.*/[0-9a-fA-F]{40}\.jpg' -print -quit 2>/dev/null)"
		fi
		if [ -z "$icon" ] && [ -f "$cache/${appid}_icon.jpg" ]; then
			icon="$cache/${appid}_icon.jpg"
		fi
	fi
done

printf '%s\n%s\n' "$name" "$icon"
"#;

async fn steam_info(appid: u32) -> SteamInfo {
	if let Some(info) = STEAM_CACHE.lock().unwrap().get(&appid) {
		return info.clone();
	}

	let appid_text = appid.to_string();

	let info = match host_text("sh", &["-c", STEAM_SCRIPT, "sh", &appid_text]).await {
		Some(output) => {
			let mut lines = output.lines();

			let name = lines
				.next()
				.map(str::trim)
				.filter(|v| !v.is_empty())
				.map(str::to_owned);

			let icon = match lines.next().map(str::trim).filter(|v| !v.is_empty()) {
				Some(path) => icon_data_url(path).await,
				None => None,
			};

			SteamInfo { name, icon }
		}
		None => SteamInfo::default(),
	};

	info!(
		"steam app {appid}: name={:?} icon={}",
		info.name,
		if info.icon.is_some() {
			"found"
		} else {
			"missing"
		}
	);

	STEAM_CACHE.lock().unwrap().insert(appid, info.clone());

	info
}

async fn icon_data_url(path: &str) -> Option<String> {
	let lower = path.to_lowercase();

	let mime = if lower.ends_with(".svg") {
		"image/svg+xml"
	} else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
		"image/jpeg"
	} else {
		"image/png"
	};

	let bytes = host_bytes("cat", &[path]).await?;

	if bytes.is_empty() {
		return None;
	}

	let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);

	Some(format!("data:{mime};base64,{encoded}"))
}

const DESKTOP_SCRIPT: &str = r#"
class="$1"
kwin="${2%.desktop}"
short="${class##*.}"
appdirs="$HOME/.local/share/applications
/usr/share/applications
$HOME/.local/share/flatpak/exports/share/applications
/var/lib/flatpak/exports/share/applications"

find_desktop() {
	while IFS= read -r dir; do
		[ -d "$dir" ] || continue
		found="$("$@" "$dir" 2>/dev/null | head -n1)"
		if [ -n "$found" ]; then
			printf '%s' "$found"
			return 0
		fi
	done <<DIRS
$appdirs
DIRS
	return 1
}

by_kwin() { [ -n "$kwin" ] && find "$1" -maxdepth 1 -type f -name "$kwin.desktop"; }
by_file() { find "$1" -maxdepth 1 -type f -iname "$class.desktop"; }
by_wmclass() { grep -rilx -F "StartupWMClass=$class" "$1"; }
by_short_file() { [ "$short" != "$class" ] && find "$1" -maxdepth 1 -type f -iname "$short.desktop"; }
by_suffix_file() { find "$1" -maxdepth 1 -type f -iname "*.$class.desktop"; }
by_name() { grep -rilx -F "Name=$class" "$1"; }
by_short_name() { [ "$short" != "$class" ] && grep -rilx -F "Name=$short" "$1"; }

desktop="$(find_desktop by_kwin || find_desktop by_file || find_desktop by_wmclass || find_desktop by_short_file || find_desktop by_suffix_file || find_desktop by_name || find_desktop by_short_name)" || exit 1

entry() { sed -n '/^\[Desktop Entry\]/,/^\[/{s/^'"$1"'=//p}' "$desktop" | head -n1; }

name="$(entry Name)"
icon="$(entry Icon)"
file=""

if [ -n "$icon" ]; then
	if [ -f "$icon" ]; then
		file="$icon"
	else
		for root in \
			"$HOME/.local/share/icons" \
			"/usr/share/icons" \
			"$HOME/.local/share/flatpak/exports/share/icons" \
			"/var/lib/flatpak/exports/share/icons" \
			"/usr/share/pixmaps"
		do
			[ -d "$root" ] || continue

			matches="$(find "$root" -type f \( -iname "$icon.svg" -o -iname "$icon.png" -o -iname "$icon.jpg" -o -iname "$icon.jpeg" \) 2>/dev/null)"
			[ -n "$matches" ] || continue

			file="$(printf '%s\n' "$matches" | grep -E '/(scalable|256x256|128x128|64x64|48x48)/|/pixmaps/' | head -n1)"
			[ -n "$file" ] || file="$(printf '%s\n' "$matches" | head -n1)"
			break
		done
	fi
fi

printf '%s\n%s\n%s\n' "$desktop" "$name" "$file"
"#;

#[derive(Clone, Default)]
struct DesktopInfo {
	name: Option<String>,
	icon: Option<String>,
}

async fn desktop_info(class: &str, kwin_desktop: &str) -> DesktopInfo {
	if class.is_empty() && kwin_desktop.is_empty() {
		return DesktopInfo::default();
	}

	let key = format!("{class}\n{kwin_desktop}");

	if let Some(info) = DESKTOP_CACHE.lock().unwrap().get(&key) {
		return info.clone();
	}

	let mut info = DesktopInfo::default();
	let mut desktop = String::new();

	if let Some(output) = host_text("sh", &["-c", DESKTOP_SCRIPT, "sh", class, kwin_desktop]).await
	{
		let mut lines = output.lines();
		desktop = lines.next().unwrap_or("").trim().to_owned();
		info.name = lines
			.next()
			.map(str::trim)
			.filter(|v| !v.is_empty())
			.map(str::to_owned);

		if let Some(path) = lines.next().map(str::trim).filter(|v| !v.is_empty()) {
			info.icon = icon_data_url(path).await;
		}
	}

	info!(
		"window class {class:?} (KWin desktop file {kwin_desktop:?}): desktop={:?} name={:?} icon={}",
		desktop,
		info.name,
		if info.icon.is_some() {
			"found"
		} else {
			"missing"
		}
	);

	DESKTOP_CACHE.lock().unwrap().insert(key, info.clone());

	info
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

fn encoder_feedback(state: &DisplayState, settings: &FocusedAppVolumeSettings) -> Value {
	let pct = (state.volume * 100.0).round() as i64;
	let bar = pct.clamp(0, 100);
	let icon = state.icon.as_deref().unwrap_or(DEFAULT_ICON);

	if !state.known {
		return json!({
			"title": state.title,
			"icon": icon,
			"value": { "value": "—", "color": "#ffffff" },
			"indicator": { "value": 0 }
		});
	}

	let mute_color = settings.colors.mute();
	let bar_color = if state.muted {
		mute_color
	} else {
		settings.colors.unmute()
	};

	json!({
		"title": state.title,
		"icon": icon,
		"value": if state.muted {
			json!({ "value": "muted", "color": mute_color })
		} else {
			json!({ "value": format!("{pct}%"), "color": "#ffffff" })
		},
		"indicator": { "value": bar, "bar_fill_c": bar_color }
	})
}

fn key_title(state: &DisplayState) -> String {
	let value = if !state.known {
		"—".to_owned()
	} else if state.muted {
		"muted".to_owned()
	} else {
		format!("{}%", (state.volume * 100.0).round() as i64)
	};

	format!("{}\n{value}", state.title)
}

pub(crate) async fn render_instance(instance: &Instance, state: &DisplayState) {
	let result = if instance.controller == "Encoder" {
		let settings = settings_for(instance);
		instance
			.set_feedback(&encoder_feedback(state, &settings))
			.await
	} else {
		let title = instance.set_title(Some(key_title(state)), None).await;
		let image = instance
			.set_image(
				Some(
					state
						.icon
						.clone()
						.unwrap_or_else(|| DEFAULT_ICON.to_owned()),
				),
				None,
			)
			.await;
		title.and(image)
	};

	if let Err(error) = result {
		warn!(
			"failed to update instance {}: {error}",
			instance.instance_id
		);
	}
}

pub(crate) async fn render_all(state: &DisplayState) {
	for instance in visible_instances(ACTION_UUID).await {
		render_instance(&instance, state).await;
	}
}

// ---------------------------------------------------------------------------
// Background tasks
// ---------------------------------------------------------------------------

const WRITE_SCRIPT: &str = r#"
volume="$1"
mute="$2"
shift 2
for node in "$@"; do
	wpctl set-mute "$node" "$mute"
	[ "$volume" = "-" ] || wpctl set-volume "$node" "$volume"
done
"#;

/// Applies queued volume/mute changes one at a time, always using the newest value.
async fn writer() {
	loop {
		WRITE_NOTIFY.notified().await;

		loop {
			let Some(write) = SHARED.lock().unwrap().pending_write.take() else {
				break;
			};

			let volume = write
				.volume
				.map(|v| format!("{:.4}", v.clamp(0.0, 1.0)))
				.unwrap_or_else(|| "-".to_owned());
			let mute = if write.muted { "1" } else { "0" };
			let nodes: Vec<String> = write.node_ids.iter().map(u32::to_string).collect();

			let mut args = vec!["-c", WRITE_SCRIPT, "sh", volume.as_str(), mute];
			args.extend(nodes.iter().map(String::as_str));

			if host_bytes("sh", &args).await.is_none() {
				warn!("failed to apply volume {volume} mute {mute} to nodes {nodes:?}");
			}
		}
	}
}

pub async fn run() {
	tokio::spawn(writer());

	let mut timer = tokio::time::interval(POLL_INTERVAL);
	timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

	let mut last_window = String::new();
	let mut focus: Option<Focus> = None;
	let mut fixed_name: Option<String> = None;
	let mut node_ids: Vec<u32> = Vec::new();
	let mut next_lookup = Instant::now();
	let mut lookup_delay = NODE_LOOKUP_MIN;
	let mut last_rendered: Option<DisplayState> = None;

	loop {
		timer.tick().await;

		let Some(poll) = poll(&last_window, &node_ids).await else {
			continue;
		};

		let focus_changed = poll.window != last_window;

		let mut display = if focus_changed {
			let Some(new_focus) = poll.focus else {
				continue;
			};

			let steam = match new_focus.appid {
				Some(appid) => steam_info(appid).await,
				None => SteamInfo::default(),
			};

			let desktop = desktop_info(&new_focus.class, &new_focus.desktop_file).await;

			fixed_name = steam.name.or(desktop.name);

			let display = DisplayState {
				title: fixed_name
					.clone()
					.unwrap_or_else(|| pretty_class(&new_focus.class)),
				icon: steam.icon.or(desktop.icon),
				..Default::default()
			};

			info!(
				"focus window={} pid={} class={:?} kwin_desktop={:?} appid={:?} title={:?}",
				poll.window,
				new_focus.pid,
				new_focus.class,
				new_focus.desktop_file,
				new_focus.appid,
				display.title
			);

			last_window = poll.window.clone();
			focus = Some(new_focus);
			node_ids.clear();
			next_lookup = Instant::now();
			lookup_delay = NODE_LOOKUP_MIN;

			display
		} else {
			SHARED.lock().unwrap().display.clone()
		};

		let Some(current) = focus.as_ref() else {
			continue;
		};

		// Find the focused app's audio streams, backing off while it has none.
		if node_ids.is_empty() && Instant::now() >= next_lookup {
			let nodes = resolve_audio_nodes(current.pid).await;

			if nodes.is_empty() {
				next_lookup = Instant::now() + lookup_delay;
				lookup_delay = (lookup_delay * 2).min(NODE_LOOKUP_MAX);
			} else {
				node_ids = nodes.iter().map(|(id, _)| *id).collect();
				display.title = fixed_name
					.clone()
					.or_else(|| matching_node_title(&current.class, &nodes))
					.unwrap_or_else(|| pretty_class(&current.class));
				lookup_delay = NODE_LOOKUP_MIN;

				info!("audio streams for pid {}: {nodes:?}", current.pid);
			}
		}

		// Volumes in this poll belong to the previous node list; only trust them
		// when focus is unchanged.
		let asked = node_ids.iter().any(|id| poll.volumes.contains_key(id));
		let states: Vec<(f32, bool)> = node_ids
			.iter()
			.filter_map(|id| poll.volumes.get(id).copied().flatten())
			.collect();

		let dial_active = {
			let state = SHARED.lock().unwrap();
			state.pending_write.is_some()
				|| state
					.last_dial
					.is_some_and(|t| t.elapsed() < DIAL_RECONCILE_DELAY)
		};

		if !focus_changed && !node_ids.is_empty() {
			if asked && states.is_empty() {
				// The streams went away (app restarted its audio); look them up again.
				node_ids.clear();
			} else if !states.is_empty() && !dial_active {
				display.volume = states.iter().map(|(v, _)| *v).sum::<f32>() / states.len() as f32;
				display.muted = states.iter().all(|(_, m)| *m);
				display.known = true;
			}
		}

		if node_ids.is_empty() {
			display.known = false;
		}

		{
			let mut state = SHARED.lock().unwrap();

			state.pid = Some(current.pid);
			state.node_ids = node_ids.clone();

			if dial_active && !focus_changed {
				// Keep the optimistic values the dial set.
				state.display.title = display.title.clone();
				state.display.icon = display.icon.clone();
				display = state.display.clone();
			} else {
				state.display = display.clone();
				state.last_dial = None;
			}
		}

		if last_rendered.as_ref() != Some(&display) {
			render_all(&display).await;
			last_rendered = Some(display);
		}
	}
}

/// Called when settings change so colours update immediately.
pub(crate) async fn rerender(instance: &Instance) {
	render_instance(instance, &current_display()).await;
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn pretty_class_names() {
		assert_eq!(pretty_class("com.anthropic.Claude"), "Claude");
		assert_eq!(pretty_class("signal"), "Signal");
		assert_eq!(pretty_class("discord"), "Discord");
		assert_eq!(pretty_class("steam_app_1091500"), "steam_app_1091500");
		assert_eq!(pretty_class(""), "Focused App");
	}

	#[test]
	fn generic_stream_names_are_ignored() {
		let nodes = vec![(1, "WEBRTC VoiceEngine".to_owned())];
		assert_eq!(matching_node_title("discord", &nodes), None);

		let nodes = vec![(1, "Firefox".to_owned())];
		assert_eq!(
			matching_node_title("firefox", &nodes),
			Some("Firefox".to_owned())
		);
	}
}
