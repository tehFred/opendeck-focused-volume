use serde::{Deserialize, Serialize};

pub const ACTIVE: &str = "#3db36b";
pub const MUTE: &str = "#ff3b30";

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct BarColors {
	pub unmute_color: Option<String>,
	pub mute_color: Option<String>,
}
