//! Which device Tern's windows draw with, and the GPUs that hung while
//! they did.
//!
//! [`choice`] runs as the window's device opens (`#[app(gpu_choice)]`): the
//! Renderer setting ([`Renderer`]) picks it, and on Automatic, Tern draws
//! without every GPU [`record_hang`] wrote to `gpu.json` in the state
//! directory ([`dir`]; `{"hung": ["<adapter name>", …]}`), so a GPU whose
//! driver hangs stays unused from the next start. Settings › Advanced ›
//! Rendering lists them and [`forget`] clears the file. Like `last-version`
//! (`crate::changelog`), an unreadable file reads as empty and a failed
//! write is logged and ignored.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use stencil_window::GpuChoice;

use crate::settings::{Renderer, Settings};

/// The file in the state directory naming the GPUs that hung.
const FILE: &str = "gpu.json";

/// `gpu.json`.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Record {
	/// Adapter names (`GpuInfo::name`) that failed command buffers while
	/// Tern drew, oldest first.
	hung: Vec<String>,
}

/// The state directory `gpu.json` lives in.
pub fn dir() -> Option<PathBuf> {
	crate::daemon::state_dir()
}

/// The device the window opens: [`choice_in`] for the saved Renderer
/// setting and the state directory.
pub fn choice() -> GpuChoice {
	let choice = choice_in(Settings::saved_renderer(), dir().as_deref());
	tracing::info!(?choice, "renderer");
	#[cfg(windows)]
	if let Some(root) = stencil_platform::user::Env::current().cache_dir("Tern") {
		stencil_ui::gfx::set_shader_cache(shader_cache(&root.join(SHADERS), crate::VERSION));
	}
	#[cfg(target_os = "linux")]
	{
		let set = stencil_platform::software_gl::added();
		if !set.is_empty() {
			tracing::info!(?set, "mesa rasterizes gl in software for the cpu renderer");
		}
	}
	choice
}

/// The folder in the cache directory the compiled shaders are kept in, a
/// folder per Tern version.
#[cfg(any(windows, test))]
const SHADERS: &str = "shaders";

/// The folder in `root` ([`SHADERS`]) that version `version` keeps its
/// compiled shaders in. Other versions' folders are removed first: a release
/// never reads the shaders of another, which would otherwise pile up with
/// each update. A failed removal is logged and tried again next launch.
#[cfg(any(windows, test))]
fn shader_cache(root: &Path, version: &str) -> PathBuf {
	if let Ok(entries) = std::fs::read_dir(root) {
		for entry in entries.flatten() {
			if entry.file_name() == version {
				continue;
			}
			let path = entry.path();
			let removed = if path.is_dir() {
				std::fs::remove_dir_all(&path)
			} else {
				std::fs::remove_file(&path)
			};
			if let Err(error) = removed {
				tracing::warn!(path = %path.display(), %error, "cannot remove old compiled shaders");
			}
		}
	}
	root.join(version)
}

/// Readies Mesa's software rasterizer when this process draws on the CPU.
///
/// That is a `window` launch whose Renderer setting is CPU, or one that
/// renders (a window, or a `headless` session) with `STENCIL_GPU=cpu`, which
/// overrides the setting ([`stencil_platform::software_gl::prepare`]). Every
/// other process drops what one before it set.
///
/// # Safety
///
/// No other thread may run: call it first thing in `main`.
#[cfg(target_os = "linux")]
pub unsafe fn prepare_environment(window: bool, headless: bool) {
	let cpu = match GpuChoice::from_env() {
		Ok(Some(choice)) => (window || headless) && choice == GpuChoice::Cpu,
		Ok(None) => window && Settings::saved_renderer() == Renderer::Cpu,
		// The device fails to open over it, saying why.
		Err(_) => false,
	};
	// SAFETY: the caller runs no other thread.
	unsafe { stencil_platform::software_gl::prepare(cpu) };
}

/// The device for `renderer`, with `gpu.json` in `dir`.
///
/// GPU is the discrete one, Integrated GPU the low-power one, CPU the CPU
/// renderer, and Automatic the system's pick without the GPUs recorded as
/// hung (a chosen device is used even when it hung).
pub fn choice_in(renderer: Renderer, dir: Option<&Path>) -> GpuChoice {
	match renderer {
		Renderer::Auto => GpuChoice::Auto { avoid: dir.map_or_else(Vec::new, hung) },
		Renderer::Gpu => GpuChoice::Discrete,
		Renderer::Integrated => GpuChoice::Integrated,
		Renderer::Cpu => GpuChoice::Cpu,
	}
}

/// The GPUs `gpu.json` in `dir` names; none when it is missing or
/// unreadable.
pub fn hung(dir: &Path) -> Vec<String> {
	let path = dir.join(FILE);
	let text = match std::fs::read(&path) {
		Ok(text) => text,
		Err(error) => {
			if error.kind() != std::io::ErrorKind::NotFound {
				tracing::warn!(path = %path.display(), %error, "cannot read the hung GPUs");
			}
			return Vec::new();
		},
	};
	match serde_json::from_slice::<Record>(&text) {
		Ok(record) => record.hung,
		Err(error) => {
			tracing::warn!(path = %path.display(), %error, "cannot parse the hung GPUs");
			Vec::new()
		},
	}
}

/// Records the adapter `name` as hung in `dir`'s `gpu.json` unless listed;
/// returns whether it is new. A failed write is logged; it still counts as
/// new.
pub fn record_hang(dir: &Path, name: &str) -> bool {
	let mut hung = hung(dir);
	if hung.iter().any(|known| known == name) {
		return false;
	}
	hung.push(name.to_owned());
	write(dir, &Record { hung });
	true
}

/// Forgets every GPU recorded as hung in `dir`: Automatic tries them again
/// from the next start.
pub fn forget(dir: &Path) {
	let path = dir.join(FILE);
	match std::fs::remove_file(&path) {
		Ok(()) => {},
		Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
		Err(error) => {
			tracing::warn!(path = %path.display(), %error, "cannot forget the hung GPUs");
		},
	}
}

/// Writes `record` to `dir`'s `gpu.json`, logging a failure.
fn write(dir: &Path, record: &Record) {
	let path = dir.join(FILE);
	let result = serde_json::to_vec_pretty(record)
		.map_err(std::io::Error::other)
		.and_then(|json| std::fs::create_dir_all(dir).and_then(|()| std::fs::write(&path, json)));
	if let Err(error) = result {
		tracing::warn!(path = %path.display(), %error, "cannot record the hung GPU");
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn the_setting_picks_the_device_and_automatic_avoids_the_hung_gpus() {
		let tmp = tempfile::tempdir().unwrap();
		let dir = Some(tmp.path());
		// Nothing recorded (or no state directory): the system's pick.
		assert_eq!(choice_in(Renderer::Auto, dir), GpuChoice::default());
		assert_eq!(choice_in(Renderer::Auto, None), GpuChoice::default());
		record_hang(tmp.path(), "AMD Radeon Pro 5500M");
		assert_eq!(choice_in(Renderer::Auto, dir), GpuChoice::Auto {
			avoid: vec![String::from("AMD Radeon Pro 5500M")],
		});
		// A chosen device is used even when it hung before.
		assert_eq!(choice_in(Renderer::Gpu, dir), GpuChoice::Discrete);
		assert_eq!(choice_in(Renderer::Integrated, dir), GpuChoice::Integrated);
		assert_eq!(choice_in(Renderer::Cpu, dir), GpuChoice::Cpu);
	}

	#[test]
	fn hangs_are_recorded_once_and_read_back_until_forgotten() {
		let dir = tempfile::tempdir().unwrap();
		// The state directory may not exist yet.
		let dir = dir.path().join("state");
		assert!(hung(&dir).is_empty());
		assert!(record_hang(&dir, "AMD Radeon Pro 5500M"));
		assert!(record_hang(&dir, "Intel UHD Graphics 630"));
		assert!(!record_hang(&dir, "AMD Radeon Pro 5500M"));
		assert_eq!(hung(&dir), ["AMD Radeon Pro 5500M", "Intel UHD Graphics 630"]);
		let saved: serde_json::Value =
			serde_json::from_slice(&std::fs::read(dir.join(FILE)).unwrap()).unwrap();
		assert_eq!(
			saved,
			serde_json::json!({"hung": ["AMD Radeon Pro 5500M", "Intel UHD Graphics 630"]})
		);
		forget(&dir);
		assert!(hung(&dir).is_empty());
		// Forgetting nothing is fine.
		forget(&dir);
	}

	#[test]
	fn compiled_shaders_are_kept_per_version_and_old_versions_go() {
		let tmp = tempfile::tempdir().unwrap();
		let root = tmp.path().join(SHADERS);
		// No folder yet: nothing to remove.
		assert_eq!(shader_cache(&root, "0.9.6"), root.join("0.9.6"));
		std::fs::create_dir_all(root.join("0.9.5")).unwrap();
		std::fs::write(root.join("0.9.5").join("a.dxbc"), b"DXBC").unwrap();
		std::fs::create_dir_all(root.join("0.9.6")).unwrap();
		std::fs::write(root.join("0.9.6").join("b.dxbc"), b"DXBC").unwrap();
		std::fs::write(root.join("stray"), b"").unwrap();
		assert_eq!(shader_cache(&root, "0.9.6"), root.join("0.9.6"));
		assert!(!root.join("0.9.5").exists());
		assert!(!root.join("stray").exists());
		assert!(root.join("0.9.6").join("b.dxbc").exists());
	}

	#[test]
	fn a_corrupt_record_reads_as_empty_and_is_replaced() {
		let dir = tempfile::tempdir().unwrap();
		std::fs::write(dir.path().join(FILE), b"{\"hung\": [1,").unwrap();
		assert!(hung(dir.path()).is_empty());
		assert!(record_hang(dir.path(), "AMD Radeon Pro 5500M"));
		assert_eq!(hung(dir.path()), ["AMD Radeon Pro 5500M"]);
	}
}
