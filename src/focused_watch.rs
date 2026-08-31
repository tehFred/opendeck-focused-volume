use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine;
use openaction::*;
use serde_json::{Value, json};

use crate::host;
use crate::sandbox::{self, SandboxInfo};

const ACTION_UUID: &str = "io.github.tehfred.focusedvolume.focusedappvolume";

const DIAL_RECONCILE_DELAY: Duration = Duration::from_millis(500);

#[derive(Clone, Default)]
pub(crate) struct DisplayState {
	title: String,
	pub(crate) volume: f32,
	pub(crate) muted: bool,
	known: bool,
	icon: Option<String>,
}

#[derive(Default)]
struct SharedState {
	pid: Option<u32>,
	title: String,
	pub(crate) volume: f32,
	pub(crate) muted: bool,
	known: bool,
	icon: Option<String>,
	node_ids: Vec<u32>,
	last_dial: Option<Instant>,
}

fn shared() -> &'static Mutex<SharedState> {
	static STATE: OnceLock<Mutex<SharedState>> = OnceLock::new();
	STATE.get_or_init(|| Mutex::new(SharedState::default()))
}

pub(crate) fn optimistic_adjust(pid: u32, delta: f32) -> Option<DisplayState> {
	let mut state = shared().lock().unwrap();

	if state.pid != Some(pid) || !state.known {
		return None;
	}

	state.volume = (state.volume + delta).clamp(0.0, 1.0);
	state.muted = false;
	state.last_dial = Some(Instant::now());

	Some(DisplayState {
		title: state.title.clone(),
		volume: state.volume,
		muted: state.muted,
		known: true,
		icon: state.icon.clone(),
	})
}

pub(crate) fn optimistic_toggle_mute(pid: u32) -> Option<DisplayState> {
	let mut state = shared().lock().unwrap();

	if state.pid != Some(pid) || !state.known {
		return None;
	}

	state.muted = !state.muted;
	state.last_dial = Some(Instant::now());

	Some(DisplayState {
		title: state.title.clone(),
		volume: state.volume,
		muted: state.muted,
		known: true,
		icon: state.icon.clone(),
	})
}

fn focused_window() -> Option<(u32, String)> {
	let script = r#"
pid="$(kdotool getactivewindow getwindowpid)" || exit 1
class="$(kdotool getactivewindow getwindowclassname 2>/dev/null || true)"
printf '%s\n%s\n' "$pid" "$class"
"#;

	let output = host::text("sh", &["-lc", script])?;
	let mut lines = output.lines();

	let pid = lines.next()?.trim().parse::<u32>().ok()?;
	let class = lines
		.next()
		.unwrap_or("Focused App")
		.trim()
		.trim_end_matches(".exe")
		.trim_end_matches(".EXE")
		.to_owned();

	Some((pid, class))
}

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

fn process_tree_pids(root: u32) -> HashSet<u32> {
	let mut result = HashSet::new();
	result.insert(root);

	let Some(output) = host::text("ps", &["-eo", "pid=,ppid="]) else {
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

fn process_tree_binaries(process_pids: &HashSet<u32>) -> HashSet<String> {
	let mut result = HashSet::new();

	let Some(output) = host::text("ps", &["-eo", "pid=,comm="]) else {
		return result;
	};

	for line in output.lines() {
		let mut parts = line.trim().splitn(2, char::is_whitespace);
		let Some(pid_str) = parts.next() else {
			continue;
		};
		let Some(comm) = parts.next() else {
			continue;
		};
		let Ok(pid) = pid_str.trim().parse::<u32>() else {
			continue;
		};
		if process_pids.contains(&pid) {
			result.insert(comm.trim().to_owned());
		}
	}

	result
}

fn collect_clients<F>(objects: &[Value], accept: F) -> (HashSet<u64>, HashMap<u64, String>)
where
	F: Fn(&Value) -> bool,
{
	let mut clients = HashSet::new();
	let mut client_names = HashMap::new();

	for client in objects {
		if client.get("type").and_then(Value::as_str) != Some("PipeWire:Interface:Client") {
			continue;
		}

		let Some(props) = client.get("info").and_then(|v| v.get("props")) else {
			continue;
		};

		if !accept(props) {
			continue;
		}

		let Some(client_id) = client.get("id").and_then(value_u64) else {
			continue;
		};

		clients.insert(client_id);

		let name = props
			.get("application.name")
			.and_then(Value::as_str)
			.unwrap_or("")
			.to_owned();

		client_names.insert(client_id, name);
	}

	(clients, client_names)
}

fn portal_instance_id_str(props: &Value) -> Option<String> {
	let value = props.get("pipewire.access.portal.instance_id")?;
	match value {
		Value::String(s) => Some(s.clone()),
		Value::Number(n) => Some(n.to_string()),
		_ => None,
	}
}

// Sandboxed apps report a sandbox-namespaced PID to PipeWire, so a host-PID
// match won't work. Try, in order:
//   1. host PID match (native apps)
//   2. sandbox instance-id match (unambiguous; unique per running sandbox)
//   3. binary-name match against process tree (last-resort fallback)
fn resolve_clients(
	objects: &[Value],
	process_pids: &HashSet<u32>,
	sandbox: Option<&SandboxInfo>,
) -> (HashSet<u64>, HashMap<u64, String>) {
	let by_pid = collect_clients(objects, |props| {
		props
			.get("application.process.id")
			.and_then(value_u32)
			.map(|p| process_pids.contains(&p))
			.unwrap_or(false)
	});

	if !by_pid.0.is_empty() {
		return by_pid;
	}

	if let Some(instance_id) = sandbox.and_then(|s| s.instance_id.as_deref()) {
		let by_instance = collect_clients(objects, |props| {
			portal_instance_id_str(props)
				.map(|s| s == instance_id)
				.unwrap_or(false)
		});

		if !by_instance.0.is_empty() {
			return by_instance;
		}
	}

	let process_binaries = process_tree_binaries(process_pids);

	if process_binaries.is_empty() {
		return by_pid;
	}

	collect_clients(objects, |props| {
		props
			.get("application.process.binary")
			.and_then(Value::as_str)
			.map(|b| process_binaries.contains(b))
			.unwrap_or(false)
	})
}

fn resolve_audio_nodes(pid: u32) -> Vec<(u32, String)> {
	let process_pids = process_tree_pids(pid);
	let sandbox = sandbox::detect(pid);

	let Some(dump) = host::text("pw-dump", &[]) else {
		return Vec::new();
	};

	let Ok(all) = serde_json::from_str::<Value>(&dump) else {
		return Vec::new();
	};

	let Some(objects) = all.as_array() else {
		return Vec::new();
	};

	let (clients, client_names) = resolve_clients(objects, &process_pids, sandbox.as_ref());

	let mut result = Vec::new();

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

		if !clients.contains(&client_id) {
			continue;
		}

		let Some(node_id) = node.get("id").and_then(value_u32) else {
			continue;
		};

		let name = props
			.get("application.name")
			.and_then(Value::as_str)
			.filter(|v| !v.is_empty())
			.map(str::to_owned)
			.or_else(|| client_names.get(&client_id).cloned())
			.unwrap_or_default();

		if !result.iter().any(|(id, _)| *id == node_id) {
			result.push((node_id, clean_title(&name)));
		}
	}

	result
}

fn choose_title(class: &str, nodes: &[(u32, String)]) -> String {
	let class_lower = class.to_ascii_lowercase();

	if !class_lower.starts_with("steam_app_")
		&& let Some((_, name)) = nodes.iter().find(|(_, name)| {
			let name_lower = name.to_ascii_lowercase();
			!name_lower.is_empty()
				&& (name_lower.contains(&class_lower) || class_lower.contains(&name_lower))
		}) {
		return clean_title(name);
	}

	nodes
		.iter()
		.find(|(_, name)| !name.is_empty())
		.map(|(_, name)| clean_title(name))
		.unwrap_or_else(|| clean_title(class))
}

pub(crate) fn target_node_ids(pid: u32) -> Vec<u32> {
	{
		let state = shared().lock().unwrap();

		if state.pid == Some(pid) && !state.node_ids.is_empty() {
			return state.node_ids.clone();
		}
	}

	resolve_audio_nodes(pid)
		.into_iter()
		.map(|(id, _)| id)
		.collect()
}

fn node_volume(node_id: u32) -> Option<(f32, bool)> {
	let node = node_id.to_string();
	let output = host::text("wpctl", &["get-volume", &node])?;

	let volume = output
		.strip_prefix("Volume:")?
		.split_whitespace()
		.next()?
		.parse::<f32>()
		.ok()?;

	let muted = output.contains("[MUTED]");

	Some((volume, muted))
}

#[derive(Default)]
pub(crate) struct DesktopEntry {
	pub(crate) name: Option<String>,
	pub(crate) icon_url: Option<String>,
}

fn resolve_desktop_entry(class: &str) -> DesktopEntry {
	let script = r#"
class="$1"

# Path lists. Unquoted expansion below relies on these paths having no spaces.
APP_DIRS="\
$HOME/.local/share/applications \
/usr/share/applications \
$HOME/.local/share/flatpak/exports/share/applications \
/var/lib/flatpak/exports/share/applications"

ICON_DIRS="\
$HOME/.local/share/icons \
/usr/share/icons \
$HOME/.local/share/flatpak/exports/share/icons \
/var/lib/flatpak/exports/share/icons \
/usr/share/pixmaps"

STEAM_ROOTS="\
$HOME/.local/share/Steam \
$HOME/.steam/steam"

# Steam/Proton windows normally use steam_app_<appid>.
# Resolve these directly from Steam's local artwork cache.
case "$class" in
	steam_app_*)
		appid="${class#steam_app_}"

		for steamroot in $STEAM_ROOTS; do
			cache="$steamroot/appcache/librarycache"

			[ -d "$cache" ] || continue

			# Current Steam cache layout.
			if [ -d "$cache/$appid" ]; then
				icon="$(
					find "$cache/$appid" -maxdepth 1 -type f 						-regex '.*/[0-9a-fA-F]\{40\}\.jpg' 						-print -quit 2>/dev/null
				)"

				if [ -n "$icon" ]; then
					printf '\n%s' "$icon"
					exit 0
				fi
			fi

			# Older Steam cache layout.
			if [ -f "$cache/${appid}_icon.jpg" ]; then
				printf '\n%s' "$cache/${appid}_icon.jpg"
				exit 0
			fi
		done
		;;
esac

desktop=""

# Flatpak apps use their reverse-DNS app-id as both the window class and the
# desktop-file basename, so try a direct filename match first.
for dir in $APP_DIRS; do
	[ -d "$dir" ] || continue

	if [ -f "$dir/$class.desktop" ]; then
		desktop="$dir/$class.desktop"
		break
	fi
done

if [ -z "$desktop" ]; then
	for dir in $APP_DIRS; do
		[ -d "$dir" ] || continue

		desktop="$(
			grep -Ril -m1 -i -F "StartupWMClass=$class" "$dir" 2>/dev/null |
			head -n1
		)"

		[ -n "$desktop" ] && break
	done
fi

if [ -z "$desktop" ]; then
	for dir in $APP_DIRS; do
		[ -d "$dir" ] || continue

		desktop="$(
			grep -Ril -m1 -i -F "Name=$class" "$dir" 2>/dev/null |
			head -n1
		)"

		[ -n "$desktop" ] && break
	done
fi

[ -n "$desktop" ] || exit 1

# Unlocalized Name= only (skips Name[XX]= locale variants and GenericName=).
name="$(sed -n 's/^Name=//p' "$desktop" | head -n1)"
icon="$(sed -n 's/^Icon=//p' "$desktop" | head -n1)"
[ -n "$icon" ] || exit 1

if [ -f "$icon" ]; then
	printf '%s\n%s' "$name" "$icon"
	exit 0
fi

for root in $ICON_DIRS; do
	[ -d "$root" ] || continue

	file="$(
		find -L "$root" -type f \
			\( -iname "$icon.svg" \
			-o -iname "$icon.png" \
			-o -iname "$icon.jpg" \
			-o -iname "$icon.jpeg" \) \
			2>/dev/null |
		grep -E '/(scalable|256x256|128x128|64x64|48x48)/|/pixmaps/' |
		head -n1
	)"

	if [ -z "$file" ]; then
		file="$(
			find -L "$root" -type f \
				\( -iname "$icon.svg" \
				-o -iname "$icon.png" \
				-o -iname "$icon.jpg" \
				-o -iname "$icon.jpeg" \) \
				2>/dev/null |
			head -n1
		)"
	fi

	if [ -n "$file" ]; then
		printf '%s\n%s' "$name" "$file"
		exit 0
	fi
done

exit 1
"#;

	let Some(output) = host::text("sh", &["-lc", script, "sh", class]) else {
		log::info!("desktop entry for {class:?}: script failed");
		return DesktopEntry::default();
	};

	let mut lines = output.split('\n');
	let name_raw = lines.next().unwrap_or("").trim();
	let path = lines.next().unwrap_or("").trim();

	let name = if name_raw.is_empty() {
		None
	} else {
		Some(clean_title(name_raw))
	};

	let icon_url = encode_icon_data_url(path);

	log::info!(
		"desktop entry for {class:?}: name={:?}, icon_path={:?}, icon_bytes={:?}",
		name,
		path,
		icon_url.as_ref().map(|s| s.len())
	);

	DesktopEntry { name, icon_url }
}

fn encode_icon_data_url(path: &str) -> Option<String> {
	if path.is_empty() {
		return None;
	}

	let lower = path.to_lowercase();
	let mime = if lower.ends_with(".svg") {
		"image/svg+xml"
	} else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
		"image/jpeg"
	} else {
		"image/png"
	};

	let bytes = host::bytes("cat", &[path])?;
	let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);

	Some(format!("data:{mime};base64,{encoded}"))
}

async fn render(title: &str, known: bool, volume: f32, muted: bool, icon: Option<&str>) {
	let pct = (volume * 100.0).round() as i64;
	let bar = pct.clamp(0, 100);

	let mut feedback = if !known {
		json!({
			"title": title,
			"value": "—",
			"indicator": 0
		})
	} else if muted {
		json!({
			"title": title,
			"value": {
				"value": "muted",
				"color": crate::color::MUTE
			},
			"indicator": {
				"value": bar,
				"bar_fill_c": crate::color::MUTE
			}
		})
	} else {
		json!({
			"title": title,
			"value": {
				"value": format!("{pct}%"),
				"color": "#ffffff"
			},
			"indicator": {
				"value": bar,
				"bar_fill_c": crate::color::ACTIVE
			}
		})
	};

	feedback["icon"] = Value::String(icon.unwrap_or("icons/appVolume.svg").to_owned());

	for instance in visible_instances(ACTION_UUID).await {
		let _ = instance.set_feedback(&feedback).await;
	}
}

pub(crate) async fn render_instance(instance: &Instance, state: &DisplayState) {
	let pct = (state.volume * 100.0).round() as i64;
	let bar = pct.clamp(0, 100);

	let mut feedback = if !state.known {
		json!({
			"title": state.title,
			"value": "—",
			"indicator": 0
		})
	} else if state.muted {
		json!({
			"title": state.title,
			"value": {
				"value": "muted",
				"color": crate::color::MUTE
			},
			"indicator": {
				"value": bar,
				"bar_fill_c": crate::color::MUTE
			}
		})
	} else {
		json!({
			"title": state.title,
			"value": {
				"value": format!("{pct}%"),
				"color": "#ffffff"
			},
			"indicator": {
				"value": bar,
				"bar_fill_c": crate::color::ACTIVE
			}
		})
	};

	feedback["icon"] = Value::String(
		state
			.icon
			.as_deref()
			.unwrap_or("icons/appVolume.svg")
			.to_owned(),
	);

	let _ = instance.set_feedback(&feedback).await;
}

pub async fn run() {
	let mut timer = tokio::time::interval(Duration::from_millis(250));

	timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

	let mut last_pid: Option<u32> = None;
	let mut last_class = String::new();

	let mut node_ids: Vec<u32> = Vec::new();
	let mut title = String::from("Focused App");
	let mut icon: Option<String> = None;

	let mut last_node_lookup = Instant::now() - Duration::from_secs(10);

	let mut last_render = String::new();

	loop {
		timer.tick().await;

		let Some((pid, class)) = focused_window() else {
			continue;
		};

		let focus_changed = last_pid != Some(pid) || last_class != class;

		if focus_changed {
			last_pid = Some(pid);
			last_class = class.clone();

			node_ids.clear();
			let mut entry = resolve_desktop_entry(&class);
			// If the window class has no matching desktop entry (typical for
			// Wine games launched via Heroic/Bottles etc), fall back to the
			// sandbox's own desktop entry so we at least show the launcher's
			// icon. choose_title() will replace the title with the PipeWire
			// application.name once audio is resolved.
			if entry.name.is_none()
				&& entry.icon_url.is_none()
				&& let Some(info) = sandbox::detect(pid)
			{
				log::info!(
					"no desktop entry for class {class:?}; falling back to \
					 sandbox app-id: kind={:?} app_id={:?}",
					info.kind,
					info.app_id
				);
				entry = resolve_desktop_entry(&info.app_id);
			}
			title = entry.name.unwrap_or_else(|| clean_title(&class));
			icon = entry.icon_url;

			last_node_lookup = Instant::now() - Duration::from_secs(10);

			last_render.clear();

			let mut state = shared().lock().unwrap();
			state.pid = Some(pid);
			state.title = title.clone();
			state.volume = 0.0;
			state.muted = false;
			state.known = false;
			state.icon = icon.clone();
			state.node_ids.clear();
			state.last_dial = None;
		}

		if node_ids.is_empty() && last_node_lookup.elapsed() >= Duration::from_secs(1) {
			last_node_lookup = Instant::now();

			let nodes = resolve_audio_nodes(pid);

			if !nodes.is_empty() {
				title = choose_title(&class, &nodes);
				node_ids = nodes.iter().map(|(id, _)| *id).collect();

				let mut state = shared().lock().unwrap();

				if state.pid == Some(pid) {
					state.title = title.clone();
					state.node_ids = node_ids.clone();
				}
			}
		}

		let (dial_active, needs_reconcile) = {
			let state = shared().lock().unwrap();

			if state.pid != Some(pid) {
				(false, false)
			} else if let Some(last) = state.last_dial {
				let elapsed = last.elapsed();

				(
					elapsed < DIAL_RECONCILE_DELAY,
					elapsed >= DIAL_RECONCILE_DELAY,
				)
			} else {
				(false, false)
			}
		};

		if dial_active {
			continue;
		}

		let states: Vec<(f32, bool)> = node_ids.iter().filter_map(|id| node_volume(*id)).collect();

		let (known, volume, muted) = if states.is_empty() {
			node_ids.clear();
			(false, 0.0, false)
		} else {
			let volume = states.iter().map(|(v, _)| *v).sum::<f32>() / states.len() as f32;

			let muted = states.iter().all(|(_, mute)| *mute);

			(true, volume, muted)
		};

		{
			let mut state = shared().lock().unwrap();

			if state.pid == Some(pid) {
				state.title = title.clone();
				state.volume = volume;
				state.muted = muted;
				state.known = known;
				state.icon = icon.clone();
				state.node_ids = node_ids.clone();

				if needs_reconcile {
					state.last_dial = None;
				}
			}
		}

		let render_key = format!(
			"{}|{}|{}|{}|{}",
			pid,
			title,
			known,
			(volume * 1000.0).round(),
			muted
		);

		if focus_changed || needs_reconcile || render_key != last_render {
			render(&title, known, volume, muted, icon.as_deref()).await;

			last_render = render_key;
		}
	}
}
