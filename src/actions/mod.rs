use serde::{Deserialize, Serialize};

macro_rules! action_uuid {
	($suffix:literal) => {
		concat!("io.github.tehfred.focusedvolume.", $suffix)
	};
}

pub(crate) use action_uuid;

#[derive(Serialize, Deserialize, Clone, Copy, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum KeyMode {
	#[default]
	Up,
	Down,
	Mute,
}

pub mod focused_app_volume;
