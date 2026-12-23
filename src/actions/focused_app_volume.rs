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

	async fn will_appear(
		&self,
		instance: &Instance,
		settings: &Self::Settings,
	) -> OpenActionResult<()> {
		focused_watch::store_settings(instance, settings);
		focused_watch::rerender(instance).await;
		Ok(())
	}

	async fn will_disappear(
		&self,
		instance: &Instance,
		_settings: &Self::Settings,
	) -> OpenActionResult<()> {
		focused_watch::forget_settings(instance);
		Ok(())
	}

	async fn did_receive_settings(
		&self,
		instance: &Instance,
		settings: &Self::Settings,
	) -> OpenActionResult<()> {
		focused_watch::store_settings(instance, settings);
		focused_watch::rerender(instance).await;
		Ok(())
	}

	async fn key_down(
		&self,
		instance: &Instance,
		settings: &Self::Settings,
	) -> OpenActionResult<()> {
		focused_watch::store_settings(instance, settings);

		match settings.mode {
			super::KeyMode::Up => adjust(settings, 1).await,
			super::KeyMode::Down => adjust(settings, -1).await,
			super::KeyMode::Mute => toggle_mute().await,
		}

		Ok(())
	}

	async fn dial_rotate(
		&self,
		instance: &Instance,
		settings: &Self::Settings,
		ticks: i16,
		_pressed: bool,
	) -> OpenActionResult<()> {
		focused_watch::store_settings(instance, settings);
		adjust(settings, ticks as i32).await;
		Ok(())
	}

	async fn dial_down(
		&self,
		instance: &Instance,
		settings: &Self::Settings,
	) -> OpenActionResult<()> {
		focused_watch::store_settings(instance, settings);
		toggle_mute().await;
		Ok(())
	}

	async fn touch_tap(
		&self,
		instance: &Instance,
		settings: &Self::Settings,
		_position: (u16, u16),
		_hold: bool,
	) -> OpenActionResult<()> {
		focused_watch::store_settings(instance, settings);
		toggle_mute().await;
		Ok(())
	}
}

async fn adjust(settings: &FocusedAppVolumeSettings, ticks: i32) {
	if ticks == 0 {
		return;
	}

	let step = settings.step.clamp(1, 20) as f32 / 100.0;

	if let Some(state) = focused_watch::adjust(ticks as f32 * step) {
		focused_watch::render_all(&state).await;
	}
}

async fn toggle_mute() {
	if let Some(state) = focused_watch::toggle_mute() {
		focused_watch::render_all(&state).await;
	}
}
