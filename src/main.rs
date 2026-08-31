//! Focused App Volume for OpenDeck.
//!
//! Controls the PipeWire audio streams belonging to the application currently
//! focused in KDE Plasma.

mod actions;
mod color;
mod focused_watch;
mod host;
mod sandbox;

use actions::focused_app_volume;
use openaction::*;

#[tokio::main]
async fn main() -> OpenActionResult<()> {
	{
		use simplelog::*;

		if let Err(error) = TermLogger::init(
			LevelFilter::Info,
			Config::default(),
			TerminalMode::Stdout,
			ColorChoice::Never,
		) {
			eprintln!("Logger initialization failed: {error}");
		}
	}

	register_action(focused_app_volume::FocusedAppVolumeAction).await;

	tokio::spawn(focused_watch::run());

	run(std::env::args().collect()).await
}
