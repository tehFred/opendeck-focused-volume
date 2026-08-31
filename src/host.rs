//! Run programs on the host, transparently wrapping with `flatpak-spawn --host`
//! when the plugin itself is executing inside a Flatpak sandbox.

use std::path::Path;
use std::process::Command;

fn build(program: &str) -> Command {
	if Path::new("/.flatpak-info").exists() {
		let mut c = Command::new("flatpak-spawn");
		c.arg("--host").arg(program);
		c
	} else {
		Command::new(program)
	}
}

pub fn bytes(program: &str, args: &[&str]) -> Option<Vec<u8>> {
	let output = build(program).args(args).output().ok()?;

	if !output.status.success() {
		return None;
	}

	Some(output.stdout)
}

pub fn text(program: &str, args: &[&str]) -> Option<String> {
	let bytes = bytes(program, args)?;
	Some(String::from_utf8_lossy(&bytes).trim().to_owned())
}

pub fn success(program: &str, args: &[&str]) -> bool {
	build(program)
		.args(args)
		.status()
		.map(|s| s.success())
		.unwrap_or(false)
}
