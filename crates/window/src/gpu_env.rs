//! The GPU environment variables every Stencil process honours where it
//! opens a device ([`gpu_options`]): `STENCIL_GPU` picks the adapter,
//! `STENCIL_GPU_SPLIT` and `STENCIL_GPU_DIRECT` work around drivers that
//! draw wrong. `stencil-gfx` reads no environment; the runtime hands it
//! what these say ([`GpuOptions`]).

use stencil_ui::gfx::{GpuChoice, GpuOptions};

/// A GPU environment variable the runtime cannot read.
#[derive(Debug, thiserror::Error)]
pub enum GpuEnvError {
	/// `STENCIL_GPU` names no known adapter preference.
	#[error("STENCIL_GPU={0:?}: expected `high-performance`, `low-power` or `cpu`")]
	Preference(String),
}

/// The options a device opens with ([`stencil_ui::gfx::Gpu::with_options`]).
///
/// `choice` unless `STENCIL_GPU` overrides it ([`gpu_preference`]), and
/// the frame data layout `STENCIL_GPU_SPLIT` and `STENCIL_GPU_DIRECT`
/// force (`1`/`true` or `0`/`false`; anything else leaves it automatic).
/// Called by the window's device boot and `stencil-harness`'s headless
/// sessions, so both read the same variables the same way.
///
/// # Errors
///
/// [`GpuEnvError::Preference`] when `STENCIL_GPU` names no preference.
pub fn gpu_options(choice: GpuChoice) -> Result<GpuOptions, GpuEnvError> {
	Ok(GpuOptions {
		choice:            gpu_preference()?.unwrap_or(choice),
		split_frame_data:  forced("STENCIL_GPU_SPLIT"),
		direct_frame_data: forced("STENCIL_GPU_DIRECT"),
	})
}

/// The device preference `STENCIL_GPU` names.
///
/// `high-performance` is [`GpuChoice::Discrete`],
/// `low-power` [`GpuChoice::Integrated`], `cpu` [`GpuChoice::Cpu`];
/// `Ok(None)` when unset or blank. Apps that prepare the process before a
/// device opens (Mesa's software rasterizer) ask it too.
///
/// # Errors
///
/// [`GpuEnvError::Preference`] for any other value.
pub fn gpu_preference() -> Result<Option<GpuChoice>, GpuEnvError> {
	match std::env::var("STENCIL_GPU") {
		Err(std::env::VarError::NotPresent) => Ok(None),
		Err(std::env::VarError::NotUnicode(value)) => {
			Err(GpuEnvError::Preference(value.to_string_lossy().into_owned()))
		},
		Ok(value) => parse_preference(&value),
	}
}

/// [`gpu_preference`] on the variable's value.
fn parse_preference(value: &str) -> Result<Option<GpuChoice>, GpuEnvError> {
	match value.trim() {
		"" => Ok(None),
		"high-performance" => Ok(Some(GpuChoice::Discrete)),
		"low-power" => Ok(Some(GpuChoice::Integrated)),
		"cpu" => Ok(Some(GpuChoice::Cpu)),
		_ => Err(GpuEnvError::Preference(value.to_owned())),
	}
}

/// The switch environment variable `name` forces: `1`/`true` on,
/// `0`/`false` off, `None` (automatic) when unset or anything else.
fn forced(name: &str) -> Option<bool> {
	parse_forced(std::env::var(name).ok().as_deref())
}

/// [`forced`] on the variable's value.
fn parse_forced(value: Option<&str>) -> Option<bool> {
	match value {
		Some("1" | "true") => Some(true),
		Some("0" | "false") => Some(false),
		_ => None,
	}
}

#[cfg(test)]
mod tests {
	use super::{GpuChoice, GpuEnvError, parse_forced, parse_preference};

	#[test]
	fn stencil_gpu_values_name_choices() {
		assert_eq!(parse_preference("high-performance").ok(), Some(Some(GpuChoice::Discrete)));
		assert_eq!(parse_preference("low-power").ok(), Some(Some(GpuChoice::Integrated)));
		assert_eq!(parse_preference(" cpu\n").ok(), Some(Some(GpuChoice::Cpu)));
		assert_eq!(parse_preference("  ").ok(), Some(None));
		assert!(matches!(
			parse_preference("warp"),
			Err(GpuEnvError::Preference(value)) if value == "warp"
		));
	}

	#[test]
	fn switches_force_on_off_or_nothing() {
		assert_eq!(parse_forced(Some("1")), Some(true));
		assert_eq!(parse_forced(Some("true")), Some(true));
		assert_eq!(parse_forced(Some("0")), Some(false));
		assert_eq!(parse_forced(Some("false")), Some(false));
		assert_eq!(parse_forced(Some("bogus")), None);
		assert_eq!(parse_forced(None), None);
	}
}
