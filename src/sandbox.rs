//! Detects whether a host PID is running inside a sandbox (Flatpak today; Snap,
//! Firejail, etc. would slot in as additional backends here).
//!
//! Callers use the returned [`SandboxInfo`] to match sandboxed audio clients in
//! PipeWire (by `instance_id`) and to find a fallback desktop entry
//! (by `app_id`), without having to know which sandbox implementation applies.

use crate::host;

#[derive(Debug)]
pub enum SandboxKind {
	Flatpak,
}

#[derive(Debug)]
pub struct SandboxInfo {
	pub kind: SandboxKind,
	/// Stable app identifier (Flatpak: reverse-DNS app-id, e.g. `org.mozilla.firefox`).
	pub app_id: String,
	/// Per-run identifier corresponding to `pipewire.access.portal.instance_id`,
	/// when the sandbox exposes one.
	pub instance_id: Option<String>,
}

pub fn detect(pid: u32) -> Option<SandboxInfo> {
	detect_flatpak(pid)
}

fn detect_flatpak(pid: u32) -> Option<SandboxInfo> {
	let content = host::text("cat", &[&format!("/proc/{pid}/root/.flatpak-info")])?;

	let mut app_id: Option<String> = None;
	let mut instance_id: Option<String> = None;

	for line in content.lines() {
		if let Some(v) = line.strip_prefix("name=") {
			app_id = Some(v.trim().to_owned());
		} else if let Some(v) = line.strip_prefix("instance-id=") {
			instance_id = Some(v.trim().to_owned());
		}
	}

	Some(SandboxInfo {
		kind: SandboxKind::Flatpak,
		app_id: app_id?,
		instance_id,
	})
}
