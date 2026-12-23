use serde::{Deserialize, Serialize};

pub const ACTIVE: &str = "#3db36b";
pub const MUTE: &str = "#ff3b30";

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct BarColors {
	pub unmute_color: Option<String>,
	pub mute_color: Option<String>,
}

fn valid_hex(color: &Option<String>) -> Option<&str> {
	let c = color.as_deref()?.trim();
	let hex = c.strip_prefix('#')?;
	(matches!(hex.len(), 3 | 6 | 8) && hex.chars().all(|ch| ch.is_ascii_hexdigit())).then_some(c)
}

impl BarColors {
	/// Bar colour while not muted.
	pub fn unmute(&self) -> &str {
		valid_hex(&self.unmute_color).unwrap_or(ACTIVE)
	}

	/// Bar and text colour while muted.
	pub fn mute(&self) -> &str {
		valid_hex(&self.mute_color).unwrap_or(MUTE)
	}
}
