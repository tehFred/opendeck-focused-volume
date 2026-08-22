use std::path::Path;
use std::process::Command as ProcessCommand;

use openaction::*;
use serde::{Deserialize, Serialize};

use crate::color::BarColors;
use crate::focused_watch;
#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct FocusedAppVolumeSettings {
	pub step: u8,
	pub mode: super::KeyMode,
	#[serde(flatten)]
	pub colors: BarColors,
}

impl Default for FocusedAppVolumeSettings {
	fn default() -> Self {
		Self {
			step: 5,
			mode: super::KeyMode::Up,
			colors: BarColors::default(),
		}
	}
}

pub struct FocusedAppVolumeAction;

#[async_trait]
impl Action for FocusedAppVolumeAction {
	const UUID: &'static str = super::action_uuid!("focusedappvolume");
	type Settings = FocusedAppVolumeSettings;

	async fn key_down(
		&self,
		instance: &Instance,
		settings: &Self::Settings,
	) -> OpenActionResult<()> {
		match settings.mode {
			super::KeyMode::Up => self.adjust(instance, settings, 1).await,
			super::KeyMode::Down => self.adjust(instance, settings, -1).await,
			super::KeyMode::Mute => self.toggle_mute(instance).await,
		}
	}

	async fn dial_rotate(
		&self,
		instance: &Instance,
		settings: &Self::Settings,
		ticks: i16,
		_pressed: bool,
	) -> OpenActionResult<()> {
		self.adjust(instance, settings, ticks as i32).await
	}

	async fn dial_down(
		&self,
		instance: &Instance,
		_settings: &Self::Settings,
	) -> OpenActionResult<()> {
		self.toggle_mute(instance).await
	}

	async fn touch_tap(
		&self,
		instance: &Instance,
		_settings: &Self::Settings,
		_position: (u16, u16),
		_hold: bool,
	) -> OpenActionResult<()> {
		self.toggle_mute(instance).await
	}

	async fn will_appear(
		&self,
		_instance: &Instance,
		_settings: &Self::Settings,
	) -> OpenActionResult<()> {
		Ok(())
	}

	async fn did_receive_settings(
		&self,
		_instance: &Instance,
		_settings: &Self::Settings,
	) -> OpenActionResult<()> {
		Ok(())
	}
}

impl FocusedAppVolumeAction {
	fn host_output(program: &str, args: &[&str]) -> Option<String> {
		let output = if Path::new("/.flatpak-info").exists() {
			ProcessCommand::new("flatpak-spawn")
				.arg("--host")
				.arg(program)
				.args(args)
				.output()
				.ok()?
		} else {
			ProcessCommand::new(program).args(args).output().ok()?
		};

		if !output.status.success() {
			return None;
		}

		Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
	}

	fn host_command(program: &str, args: &[&str]) -> bool {
		let status = if Path::new("/.flatpak-info").exists() {
			ProcessCommand::new("flatpak-spawn")
				.arg("--host")
				.arg(program)
				.args(args)
				.status()
		} else {
			ProcessCommand::new(program).args(args).status()
		};

		status.map(|s| s.success()).unwrap_or(false)
	}

	fn focused_pid() -> Option<u32> {
		Self::host_output("kdotool", &["getactivewindow", "getwindowpid"])?
			.parse()
			.ok()
	}

	async fn adjust(
		&self,
		instance: &Instance,
		settings: &FocusedAppVolumeSettings,
		ticks: i32,
	) -> OpenActionResult<()> {
		if ticks == 0 {
			return Ok(());
		}

		let Some(pid) = Self::focused_pid() else {
			return Ok(());
		};

		let node_ids = focused_watch::target_node_ids(pid);

		if node_ids.is_empty() {
			return Ok(());
		}

		let step = settings.step.clamp(1, 20) as f32 / 100.0;
		let delta = ticks as f32 * step;

		let Some(state) = focused_watch::optimistic_adjust(pid, delta) else {
			return Ok(());
		};

		// Absolute PipeWire target. Never relative, never above 1.0.
		let target = format!("{:.4}", state.volume);

		for node_id in node_ids {
			let node = node_id.to_string();

			Self::host_command("wpctl", &["set-mute", &node, "0"]);

			Self::host_command("wpctl", &["set-volume", &node, &target]);
		}

		focused_watch::render_instance(instance, &state).await;

		Ok(())
	}

	async fn toggle_mute(&self, instance: &Instance) -> OpenActionResult<()> {
		let Some(pid) = Self::focused_pid() else {
			return Ok(());
		};

		let node_ids = focused_watch::target_node_ids(pid);

		if node_ids.is_empty() {
			return Ok(());
		}

		let Some(state) = focused_watch::optimistic_toggle_mute(pid) else {
			return Ok(());
		};

		let target = if state.muted { "1" } else { "0" };

		for node_id in node_ids {
			let node = node_id.to_string();

			Self::host_command("wpctl", &["set-mute", &node, target]);
		}

		focused_watch::render_instance(instance, &state).await;

		Ok(())
	}
}
