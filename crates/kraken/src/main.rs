//! `kraken [dir]`: the git client, opening the repository containing `dir`
//! (default: the current directory; the welcome screen outside any
//! repository).
//!
//! `kraken shot [views…] [--repo DIR] [--out DIR] [--size WxH] [--scale S]
//! [--theme light|dark|both]` renders views offscreen to PNGs instead (see
//! `view::shot`).

use std::{path::PathBuf, process::ExitCode};

use stencil_kraken::{
	session::{Session, Waker},
	settings::Settings,
	view::{Kraken, shot, window},
};
use stencil_ui::gfx::Gpu;

fn main() -> ExitCode {
	let args: Vec<String> = std::env::args().skip(1).collect();
	let gpu = match Gpu::new() {
		Ok(gpu) => gpu,
		Err(err) => {
			eprintln!("kraken: no GPU: {err}");
			return ExitCode::FAILURE;
		},
	};
	if args.first().is_some_and(|a| a == "shot") {
		let result = shot::ShotConfig::parse(&args[1..]).and_then(|config| shot::run(&gpu, &config));
		return match result {
			Ok(()) => ExitCode::SUCCESS,
			Err(err) => {
				eprintln!("kraken shot: {err}");
				ExitCode::FAILURE
			},
		};
	}
	let dir = args
		.iter()
		.find(|arg| !arg.starts_with('-'))
		.map_or_else(|| std::env::current_dir().unwrap_or_default(), PathBuf::from);
	let session = Session::new(Settings::load(), Waker::default(), Some(&dir));
	window::run(gpu, Kraken::new(session))
}
