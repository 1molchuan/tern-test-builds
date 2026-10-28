//! GPUs that stopped responding while the window drew
//! ([`stencil_window::Doc::gpu_hung`]).
//!
//! On the Automatic renderer a hang records the adapter in `gpu.json`
//! ([`crate::gpu`]), so the next start draws without it, and asks once per
//! process whether to restart now in a native message box: AppKit draws it,
//! so it shows while the GPU is stuck. Settings › Advanced › Rendering lists
//! the GPUs recorded and forgets them ([`forget`]). Headless sessions keep
//! the record in memory, never in the user's state directory.
//!
//! A device the system removed or reset ([`stencil_window::Doc::gpu_lost`])
//! draws nothing more: [`lost`] asks once per process whether to restart.

use std::{
	path::PathBuf,
	sync::atomic::{AtomicBool, Ordering},
};

use stencil_ui::gfx::GpuInfo;
use stencil_window::{DialogId, DialogResult, MessageBox, MessageKind};

use super::{Tern, commands::Command};
use crate::settings::Renderer;

/// The restart question was asked in this process (by any window).
static ASKED: AtomicBool = AtomicBool::new(false);
/// The lost device was reported in this process (by any window).
static LOST: AtomicBool = AtomicBool::new(false);

/// What a window knows of the GPUs that hung.
#[derive(Debug, Default)]
pub struct Hangs {
	/// The state directory `gpu.json` lives in; `None` keeps the record in
	/// memory (headless sessions, no state directory).
	dir:     Option<PathBuf>,
	/// The GPUs recorded as hung, oldest first.
	hung:    Vec<String>,
	/// The open restart question.
	ask:     Option<DialogId>,
	/// The Renderer setting the window's device opened for: another one
	/// takes a restart.
	started: Renderer,
}

/// The window renders ([`stencil_window::Doc::gpu`]): reads the GPUs
/// recorded as hung, unless the session leaves no files behind.
pub fn attach(app: &mut Tern) {
	let dir = if app.session.ephemeral() {
		None
	} else {
		crate::gpu::dir()
	};
	attach_in(app, dir);
}

/// [`attach`] with `gpu.json` in `dir`.
fn attach_in(app: &mut Tern, dir: Option<PathBuf>) {
	app.hangs.hung = dir.as_deref().map_or_else(Vec::new, crate::gpu::hung);
	app.hangs.dir = dir;
	app.hangs.started = app.session.settings.renderer;
}

/// Whether the Renderer setting changed since the window's device opened,
/// so a restart would draw with another one.
pub fn restart_pending(app: &Tern) -> bool {
	app.session.settings.renderer != app.hangs.started
}

/// The GPUs recorded as hung, oldest first.
pub fn hung(app: &Tern) -> &[String] {
	&app.hangs.hung
}

/// Forgets the GPUs recorded as hung: Automatic tries them again from the
/// next start.
pub fn forget(app: &mut Tern) {
	if let Some(dir) = &app.hangs.dir {
		crate::gpu::forget(dir);
	}
	app.hangs.hung.clear();
	stencil_kit::prefs::refresh(app);
	app.render();
}

/// The device `info` names hung on command buffers (`hangs` in this
/// process so far).
///
/// On the Automatic renderer, unless it is the CPU renderer, records it
/// and asks once per process whether to restart without it.
pub fn stopped(app: &mut Tern, info: &GpuInfo, hangs: u64) {
	let renderer = app.session.settings.renderer;
	tracing::warn!(gpu = %info, hangs, ?renderer, "the gpu stopped responding");
	if renderer != Renderer::Auto || info.cpu {
		return;
	}
	let new = !app.hangs.hung.contains(&info.name);
	if new {
		if let Some(dir) = &app.hangs.dir {
			crate::gpu::record_hang(dir, &info.name);
		}
		app.hangs.hung.push(info.name.clone());
		stencil_kit::prefs::refresh(app);
	}
	if ASKED.swap(true, Ordering::Relaxed) {
		return;
	}
	/// Where the next start draws instead (macOS has no CPU renderer).
	const INSTEAD: &str = if cfg!(target_os = "macos") {
		"on the Mac's integrated graphics, if it has them"
	} else {
		"on the integrated graphics, or else on the CPU"
	};
	let detail = format!(
		"{} stopped responding while Tern was drawing, which can freeze the screen. From its next \
		 start, Tern draws without it: {INSTEAD}. Restart now to switch; your programs keep running.",
		info.name
	);
	app.hangs.ask = Some(app.system.message_box(MessageBox {
		kind:     MessageKind::Warning,
		title:    Some(String::from("Graphics card stopped responding")),
		message:  String::from("The graphics card stopped responding"),
		detail:   Some(detail),
		buttons:  vec![String::from("Restart Now"), String::from("Later")],
		default:  0,
		cancel:   Some(1),
		checkbox: None,
	}));
	app.render();
}

/// Reports a lost GPU device and offers a restart.
///
/// The device `info` names was lost (`reason`, the system's, when it gives
/// one): the windows can't draw any more, so this asks once per process,
/// in a native message box the system draws, whether to restart now. Unlike
/// a hang, nothing is recorded: a driver update or reset loses a device
/// that works again after a restart.
pub fn lost(app: &mut Tern, info: &GpuInfo, reason: Option<&str>) {
	if LOST.swap(true, Ordering::Relaxed) {
		return;
	}
	let why = reason.map_or_default(|reason| format!(" ({reason})"));
	let detail = format!(
		"{} stopped working{why}, so Tern's windows can't draw any more. Restart Tern to draw \
		 again; your programs keep running.",
		info.name
	);
	app.hangs.ask = Some(app.system.message_box(MessageBox {
		kind:     MessageKind::Warning,
		title:    Some(String::from("Tern can't draw")),
		message:  String::from("The graphics device stopped working"),
		detail:   Some(detail),
		buttons:  vec![String::from("Restart Now"), String::from("Later")],
		default:  0,
		cancel:   Some(1),
		checkbox: None,
	}));
	app.render();
}

/// A dialog [`stopped`] opened answered; whether it was ours. Restart Now
/// restarts Tern ([`Command::RestartTern`]).
pub fn dialog(app: &mut Tern, id: DialogId, result: &DialogResult) -> bool {
	if app.hangs.ask != Some(id) {
		return false;
	}
	app.hangs.ask = None;
	if matches!(result, DialogResult::Message { button: 0, .. }) {
		Command::RestartTern.run(app);
	}
	true
}

#[cfg(test)]
mod tests {
	use stencil_window::Doc;

	use super::*;
	use crate::{session::Session, settings::Settings};

	fn gpu(name: &str, cpu: bool) -> GpuInfo {
		GpuInfo {
			name: name.to_owned(),
			backend: if cpu { "Vulkan" } else { "Metal" },
			driver: String::new(),
			software: cpu,
			cpu,
			cpu_missing: false,
		}
	}

	#[test]
	fn a_fault_on_automatic_records_the_gpu_for_the_next_start() {
		let tmp = tempfile::tempdir().unwrap();
		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		attach_in(&mut app, Some(tmp.path().to_owned()));
		let amd = gpu("AMD Radeon Pro 5500M", false);
		app.gpu_hung(&amd, 1);
		app.gpu_hung(&amd, 3);
		assert_eq!(crate::gpu::hung(tmp.path()), ["AMD Radeon Pro 5500M"]);
		assert_eq!(hung(&app), ["AMD Radeon Pro 5500M"]);
		assert_eq!(
			crate::gpu::choice_in(Renderer::Auto, Some(tmp.path())),
			stencil_window::GpuChoice::Auto { avoid: vec![amd.name.clone()] }
		);
		// The CPU renderer is never avoided.
		app.gpu_hung(&gpu("llvmpipe (LLVM 19.1.7, 256 bits)", true), 4);
		assert_eq!(crate::gpu::hung(tmp.path()), ["AMD Radeon Pro 5500M"]);
		forget(&mut app);
		assert!(crate::gpu::hung(tmp.path()).is_empty());
		assert!(hung(&app).is_empty());
	}

	#[test]
	fn a_chosen_renderer_records_nothing() {
		let tmp = tempfile::tempdir().unwrap();
		let settings = Settings { renderer: Renderer::Gpu, ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, PathBuf::from("/tmp"), true));
		attach_in(&mut app, Some(tmp.path().to_owned()));
		app.gpu_hung(&gpu("AMD Radeon Pro 5500M", false), 1);
		assert!(crate::gpu::hung(tmp.path()).is_empty());
		assert!(hung(&app).is_empty());
	}
}
